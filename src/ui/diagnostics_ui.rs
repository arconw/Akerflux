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
    model.on_editor_readback({
        let weak = ui.as_weak();
        move |cut| {
            if let Some(ui) = weak.upgrade() {
                read_back(&ui, if cut { "cut" } else { "copy" }, "composer_text");
            }
        }
    });
    model.on_editor_paste(|text, start, end| {
        let inserted = (end >= start)
            .then(|| selection(text.as_str(), start, end))
            .flatten();
        payload("paste", "composer_text", "inserted", inserted);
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
            if std::thread::Builder::new().name("akerflux-clipboard-test".into()).spawn(move || {
                let status = match test_system_clipboard() {
                    Ok(true) => "Both clipboard round trips matched. The previous text was restored.",
                    Ok(false) => "The clipboard test recorded a mismatch or could not verify restoration.",
                    Err(_) => "The clipboard test could not run. Copy some plain text and try again.",
                };
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let model = ui.global::<DiagnosticsModel>();
                    model.set_testing_clipboard(false);
                    model.set_status(status.into());
                });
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

pub(super) fn test_system_clipboard() -> Result<bool, arboard::Error> {
    let result = round_trips();
    if let Err(error) = &result {
        diagnostics::record("clipboard_test", || {
            let outcome = match error {
                arboard::Error::ContentNotAvailable => "text_unavailable",
                arboard::Error::ClipboardNotSupported => "backend_unavailable",
                arboard::Error::ClipboardOccupied => "busy",
                arboard::Error::ConversionFailure => "conversion_failed",
                _ => "error",
            };
            format!("outcome={outcome}")
        });
    }
    result
}

fn round_trips() -> Result<bool, arboard::Error> {
    // Independent system clipboard handles bypass the composer, selection
    // handlers and Slint's clipboard integration.
    let mut writer = arboard::Clipboard::new()?;
    let mut reader = arboard::Clipboard::new()?;
    let original = reader.get_text()?;
    let mut last_sample = None;
    let mut matched = true;
    let small = "Akerflux clipboard test. Проверка.\n".to_owned();
    let large = "ЖЯю".repeat(51_200);
    for (name, sample) in [("small", small), ("large", large)] {
        if !diagnostics::enabled() {
            break;
        }
        if last_sample
            .as_ref()
            .is_some_and(|last| !reader.get_text().is_ok_and(|text| text == *last))
        {
            diagnostics::record("clipboard_test", || "outcome=clipboard_changed".into());
            return Ok(false);
        }
        payload("round_trip", name, "write_attempt", Some(&sample));
        if set_test_clipboard(&mut writer, &sample).is_err() {
            matched = false;
            diagnostics::record("clipboard_test", || {
                format!("sample={name} outcome=write_error")
            });
            break;
        }
        let read = reader.get_text().ok();
        payload("round_trip", name, "readback", read.as_deref());
        let same = read.as_deref() == Some(sample.as_str());
        diagnostics::record("clipboard_test", || format!("sample={name} matched={same}"));
        matched &= same;
        last_sample = read.or(Some(sample));
    }
    // Avoid overwriting a third party's new clipboard selection. If reading
    // failed altogether, there is no reliable way to attribute the selection.
    let restored = last_sample.is_some_and(|sample| {
        reader.get_text().is_ok_and(|value| value == sample)
            && set_test_clipboard(&mut writer, &original).is_ok()
            && reader.get_text().is_ok_and(|value| value == original)
    });
    diagnostics::record("clipboard_test", || {
        format!("previous_text_restored={restored}")
    });
    Ok(matched && restored)
}

fn set_test_clipboard(
    clipboard: &mut arboard::Clipboard,
    text: &str,
) -> Result<(), arboard::Error> {
    #[cfg(target_os = "linux")]
    {
        use arboard::SetExtLinux;
        clipboard.set().exclude_from_history().text(text)
    }
    #[cfg(not(target_os = "linux"))]
    clipboard.set_text(text)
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

pub(super) fn read_back(ui: &AppWindow, operation: &'static str, handler: &'static str) {
    if diagnostics::enabled() {
        let text = WindowInner::from_pub(ui.window())
            .context()
            .platform()
            .clipboard_text(Clipboard::DefaultClipboard);
        payload(operation, handler, "readback", text.as_deref());
    }
}
