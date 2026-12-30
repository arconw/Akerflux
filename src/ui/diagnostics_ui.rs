use super::{AppWindow, DiagnosticsModel};
use crate::diagnostics;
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
                .set_title("Save diagnostics logs")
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
                            Ok(()) => "Diagnostics logs saved.",
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                "No diagnostics have been recorded."
                            }
                            Err(_) => "Could not save the diagnostics logs.",
                        };
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.global::<DiagnosticsModel>().set_status(status.into());
                        });
                    })
                    .is_err()
                    && let Some(ui) = fallback.upgrade()
                {
                    ui.global::<DiagnosticsModel>()
                        .set_status("Could not save the diagnostics logs.".into());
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

    #[test]
    fn unchanged_selection_is_not_a_paste() {
        // With no clipboard offer, the cursor can still be at the end of the selection.
        assert_eq!(inserted_text("selected", "selected", 0, 8), None);
        assert_eq!(inserted_text("selected", "", 0, 0), None);
        assert_eq!(inserted_text("aЖz", "aЯz", 1, 3), Some("Я"));
        assert_eq!(inserted_text("aЖz", "aЯz", 1, 2), None);
    }

}
