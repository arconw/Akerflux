use super::{AppWindow, DiagnosticsModel};
use crate::diagnostics;
use i_slint_core::platform::Clipboard;
use i_slint_core::window::WindowInner;
use sha2::{Digest, Sha256};
use slint::{ComponentHandle, Timer, TimerMode};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub(super) struct DiagnosticSession;

impl Drop for DiagnosticSession {
    fn drop(&mut self) {
        diagnostics::stop();
    }
}

pub(super) fn attach(ui: &AppWindow, directory: PathBuf, qt: bool) -> DiagnosticSession {
    let timer = Rc::new(Timer::default());
    let model = ui.global::<DiagnosticsModel>();
    model.on_toggle({
        let directory = directory.clone();
        let weak = ui.as_weak();
        move |enabled| {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<DiagnosticsModel>();
            let status = if enabled {
                match diagnostics::start(&directory, window_backend(&ui, qt)) {
                    Ok(()) => {
                        timer.start(
                            TimerMode::Repeated,
                            Duration::from_millis(200),
                            diagnostics::heartbeat,
                        );
                        "Diagnostics enabled."
                    }
                    Err(_) => "Could not start diagnostics.",
                }
            } else {
                timer.stop();
                diagnostics::stop();
                "Diagnostics stopped."
            };
            model.set_enabled(diagnostics::enabled());
            model.set_status(status.into());
        }
    });
    model.on_open_folder({
        let directory = directory.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let result = diagnostics::prepare_directory(&directory)
                    .and_then(|()| super::open_configuration_folder(&directory));
                let status = if result.is_ok() {
                    ""
                } else {
                    "Could not open the diagnostic log folder."
                };
                ui.global::<DiagnosticsModel>().set_status(status.into());
            }
        }
    });
    model.on_save_report({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let weak = ui.as_weak();
            let directory = directory.clone();
            let dialog = rfd::AsyncFileDialog::new()
                .set_parent(&ui.window().window_handle())
                .set_title("Save diagnostics report")
                .set_file_name("akerflux-diagnostics.txt")
                .add_filter("Text file", &["txt"]);
            let _ = slint::spawn_local(async move {
                let Some(file) = dialog.save_file().await else {
                    return;
                };
                let path = file.path().to_owned();
                let fallback = weak.clone();
                if std::thread::Builder::new()
                    .name("akerflux-diagnostics-export".into())
                    .spawn(move || {
                        let result = diagnostics::save_report(&directory, &path);
                        let status = match result {
                            Ok(()) => "Diagnostics report saved.",
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                "No diagnostics have been recorded."
                            }
                            Err(_) => "Could not save the diagnostics report.",
                        };
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.global::<DiagnosticsModel>().set_status(status.into());
                        });
                    })
                    .is_err()
                    && let Some(ui) = fallback.upgrade()
                {
                    ui.global::<DiagnosticsModel>()
                        .set_status("Could not save the diagnostics report.".into());
                }
            });
        }
    });
    model.on_editor_write(|cut, text, anchor, cursor| {
        let operation = if cut { "cut" } else { "copy" };
        let selected = selection(text.as_str(), anchor, cursor);
        diagnostics::record("clipboard", || {
            format!(
                "operation={operation} handler=composer_text selection_bytes={}",
                selected.map_or(0, str::len),
            )
        });
        if selected.is_some_and(|text| !text.is_empty()) {
            payload(operation, "composer_text", "write_attempt", selected);
        }
    });
    model.on_editor_paste(|before, after, start, end| {
        if let Some(inserted) = inserted_text(&before, &after, start, end) {
            payload("paste", "composer_text", "inserted", Some(inserted));
        } else {
            diagnostics::record("clipboard", || {
                let phase = if before == after { "unchanged" } else { "no_insertion" };
                format!("operation=paste handler=composer_text phase={phase}")
            });
        }
    });
    model.on_test_clipboard({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<DiagnosticsModel>();
            if !diagnostics::enabled() || model.get_testing_clipboard() {
                return;
            }
            model.set_testing_clipboard(true);
            model.set_status("Testing the system clipboard…".into());
            let weak = ui.as_weak();
            if slint::spawn_local(async move {
                let Some(ui) = weak.upgrade() else { return };
                let status = match test_system_clipboard(&ui).await {
                    Some(true) => "Both clipboard round trips matched. The previous text was restored.",
                    Some(false) => "The clipboard test recorded a mismatch or could not verify restoration.",
                    None => "The clipboard test could not run. Copy some plain text and try again.",
                };
                let model = ui.global::<DiagnosticsModel>();
                model.set_testing_clipboard(false);
                if model.get_enabled() {
                    model.set_status(status.into());
                }
            }).is_err() {
                model.set_testing_clipboard(false);
                model.set_status("Could not start the clipboard test.".into());
            }
        }
    });
    DiagnosticSession
}

fn window_backend(ui: &AppWindow, qt: bool) -> &'static str {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = ui.window().window_handle();
    let raw = handle.window_handle().ok().map(|handle| handle.as_raw());
    match (qt, raw) {
        (false, Some(RawWindowHandle::Wayland(_))) => "winit_wayland",
        (false, Some(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))) => "winit_x11",
        (true, Some(RawWindowHandle::Wayland(_))) => "qt_wayland",
        (true, Some(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))) => "qt_x11",
        (false, _) => "winit",
        (true, _) => "qt",
    }
}

fn clipboard_text(ui: &AppWindow) -> Option<String> {
    WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard)
}

// A Wayland write queues an offer. Only the explicit clipboard test waits
// for it. Ordinary copies log the attempt and leave the next read to paste.
async fn replace_text(ui: &AppWindow, previous: &str, expected: &str) -> Option<String> {
    if clipboard_text(ui).as_deref() != Some(previous) {
        diagnostics::record("clipboard_test", || "outcome=clipboard_changed".into());
        return None;
    }
    super::set_text_clipboard(ui, expected, Clipboard::DefaultClipboard);
    for _ in 0..40 {
        let (ready, tick) = tokio::sync::oneshot::channel();
        Timer::single_shot(Duration::from_millis(25), move || {
            let _ = ready.send(());
        });
        tick.await.ok()?;
        match clipboard_text(ui) {
            Some(text) if text == expected => return Some(text),
            Some(text) if text != previous => {
                diagnostics::record("clipboard_test", || "outcome=clipboard_changed".into());
                return None;
            }
            _ => {}
        }
    }
    diagnostics::record("clipboard_test", || "outcome=timeout".into());
    None
}

async fn test_system_clipboard(ui: &AppWindow) -> Option<bool> {
    let Some(original) = clipboard_text(ui).filter(|text| !text.is_empty()) else {
        diagnostics::record("clipboard_test", || "outcome=text_unavailable".into());
        return None;
    };
    let small = "Akerflux clipboard test. Проверка.\n";
    let large = "ЖЯю".repeat(51_200);
    let mut last_sample = None;
    let mut completed = true;
    for (name, sample) in [("small", small), ("large", large.as_str())] {
        if !diagnostics::enabled() {
            completed = false;
            break;
        }
        payload("round_trip", name, "write_attempt", Some(sample));
        let read = replace_text(ui, last_sample.unwrap_or(original.as_str()), sample).await;
        diagnostics::record("clipboard_test", || {
            format!("sample={name} matched={}", read.is_some())
        });
        let Some(read) = read else {
            completed = false;
            break;
        };
        payload("round_trip", name, "readback", Some(&read));
        last_sample = Some(sample);
    }
    // Restore only if the clipboard still contains our last verified sample.
    let restored = match last_sample {
        Some(sample) => replace_text(ui, sample, &original).await.is_some(),
        None => false,
    };
    diagnostics::record("clipboard_test", || {
        format!("previous_text_restored={restored}")
    });
    Some(completed && restored)
}

fn inserted_text<'a>(before: &str, after: &'a str, start: i32, end: i32) -> Option<&'a str> {
    if before == after || end <= start {
        return None;
    }
    selection(after, start, end)
}

fn selection(text: &str, anchor: i32, cursor: i32) -> Option<&str> {
    let start = usize::try_from(anchor.min(cursor)).ok()?;
    let end = usize::try_from(anchor.max(cursor)).ok()?;
    text.get(start..end)
}

pub(super) fn payload(
    operation: &'static str,
    handler: &'static str,
    phase: &'static str,
    text: Option<&str>,
) {
    diagnostics::record("clipboard", || match text {
        Some(text) => format!(
            "operation={operation} handler={handler} phase={phase} bytes={} sha256={:x}",
            text.len(),
            Sha256::digest(text.as_bytes()),
        ),
        None => format!("operation={operation} handler={handler} phase={phase} text=unavailable"),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    #[test]
    fn unchanged_selection_is_not_a_paste() {
        // With no clipboard offer, the cursor can still be at the end of the selection.
        assert_eq!(inserted_text("selected", "selected", 0, 8), None);
        assert_eq!(inserted_text("selected", "", 0, 0), None);
        assert_eq!(inserted_text("aЖz", "aЯz", 1, 3), Some("Я"));
        assert_eq!(inserted_text("aЖz", "aЯz", 1, 2), None);
    }

    #[test]
    fn clipboard_test_waits_for_the_offer_and_leaves_a_new_copy_alone() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let write = |text| super::super::set_text_clipboard(&ui, text, Clipboard::DefaultClipboard);
        let mut cx = Context::from_waker(Waker::noop());
        let tick = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(30));

        write("old");
        let mut check = std::pin::pin!(replace_text(&ui, "old", "sample"));
        assert!(check.as_mut().poll(&mut cx).is_pending());
        write("old");
        tick();
        assert!(check.as_mut().poll(&mut cx).is_pending());
        write("sample");
        tick();
        assert_eq!(check.as_mut().poll(&mut cx), Poll::Ready(Some("sample".into())));

        let mut check = std::pin::pin!(replace_text(&ui, "sample", "next"));
        assert!(check.as_mut().poll(&mut cx).is_pending());
        write("another application");
        tick();
        assert_eq!(check.as_mut().poll(&mut cx), Poll::Ready(None));
        let mut restore = std::pin::pin!(replace_text(&ui, "sample", "old"));
        assert_eq!(restore.as_mut().poll(&mut cx), Poll::Ready(None));
        assert_eq!(clipboard_text(&ui).as_deref(), Some("another application"));
    }
}
