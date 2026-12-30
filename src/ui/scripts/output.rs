use super::{AppWindow, Shared, ViewState};
use crate::app::Controller;
use crate::script_runs::{ScriptReport, ScriptRuns};
use crate::ui::{ScriptOutputModel, diff_actions, draft, set_text_clipboard};
use slint::ComponentHandle;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const PAGE_BYTES: u64 = 32 * 1024;
// Keep layout work bounded during a burst of short lines. Earlier output
// stays in the log and can be paged through after pausing the tail.
const LIVE_TAIL_LINES: usize = 160;
const DRAFT_BYTES: u64 = 4096;
const COPY_LIMIT: u64 = draft::MAX_PASTE_BYTES as u64;

#[derive(Default)]
pub(super) struct OutputView {
    id: Option<String>,
    last_started: Option<String>,
    log_len: u64,
    shown_start: u64,
    live_tail: bool,
    page_end: Option<u64>,
    last_read: Option<Instant>,
}

impl OutputView {
    fn open(&mut self, ui: &AppWindow, id: &str) {
        *self = Self { id: Some(id.to_owned()), last_started: self.last_started.take(), ..Self::default() };
        let model = ui.global::<ScriptOutputModel>();
        model.set_text("".into());
        model.set_error("".into());
    }
}

pub(super) fn sync(ui: &AppWindow, controller: &Controller, view: &mut OutputView) {
    let runs = controller.script_runs();
    if let Some(id) = runs.last_started()
        && view.last_started.as_deref() != Some(id)
    {
        view.last_started = Some(id.to_owned());
        view.open(ui, id);
    }
    let model = ui.global::<ScriptOutputModel>();
    if let Some(failure) = controller.script_failure() {
        if model.get_failure_id().as_str() != failure.id {
            model.set_failure_id(failure.id.as_str().into());
            model.set_failure(format!("“{}” failed · {}", failure.name, failure.status.label()).into());
        }
    } else if !model.get_failure_id().is_empty() {
        model.set_failure_id("".into());
        model.set_failure("".into());
    }
    let Some((report, log)) = current(runs, view) else {
        model.set_id("".into());
        return;
    };
    let switched = model.get_id().as_str() != report.id;
    if switched {
        model.set_title(report.name.as_str().into());
        model.set_log_path(log.to_string_lossy().as_ref().into());
        model.set_id(report.id.as_str().into());
    }
    let status = report.status.label();
    if model.get_status().as_str() != status {
        model.set_status(status.into());
    }
    if model.get_running() != report.status.running() {
        model.set_running(report.status.running());
    }
    let force = view.last_read.is_none();
    // The log of a server on another machine comes over SSH, less often.
    let remote = crate::desktop_sync::window_server().filter(|server| server.target.is_some());
    let every = Duration::from_millis(if remote.is_some() { 500 } else { 200 });
    if !force && view.last_read.is_some_and(|last| last.elapsed() < every) {
        return;
    }
    view.last_read = Some(Instant::now());
    let result = (|| {
        let latest = view.page_end.is_none();
        let live_tail = latest && report.status.running();
        if !force && !latest {
            return Ok(());
        }
        let (start, len, bytes) = match remote {
            Some(server) => {
                let call = crate::desktop_sync::Call::ReadTail { path: log.clone(), end: view.page_end, limit: PAGE_BYTES };
                let tail = crate::desktop_sync::call_as::<crate::desktop_sync::FileTail>(&*server.calls, call)
                    .map_err(io::Error::other)?;
                if !force && view.log_len == tail.len && view.live_tail == live_tail {
                    return Ok(());
                }
                (tail.start, tail.len, tail.bytes)
            }
            None => {
                let mut file = File::open(&log)?;
                let len = file.metadata()?.len();
                if !force && view.log_len == len && view.live_tail == live_tail {
                    return Ok(());
                }
                let end = view.page_end.unwrap_or(len).min(len);
                let start = end.saturating_sub(PAGE_BYTES);
                file.seek(SeekFrom::Start(start))?;
                let mut bytes = Vec::new();
                file.take(end - start).read_to_end(&mut bytes)?;
                (start, len, bytes)
            }
        };
        let skip = preview_start(&bytes, start, live_tail);
        view.log_len = len;
        view.shown_start = start + skip as u64;
        view.live_tail = live_tail;
        model.set_latest(latest);
        model.set_earlier(view.shown_start > 0);
        model.set_text(String::from_utf8_lossy(&bytes[skip..]).as_ref().into());
        if force {
            model.set_scroll_request(model.get_scroll_request().wrapping_add(1));
        }
        Ok::<(), io::Error>(())
    })();
    if let Err(error) = result {
        model.set_error(format!("Could not read the output log: {error}").into());
    }
}

fn preview_start(bytes: &[u8], offset: u64, live_tail: bool) -> usize {
    if live_tail
        && let Some((newline, _)) = bytes.iter().enumerate().rev()
            .filter(|&(index, byte)| *byte == b'\n' && index + 1 < bytes.len())
            .nth(LIVE_TAIL_LINES - 1)
    {
        return newline + 1;
    }
    // A byte-limited page can begin partway through a UTF-8 character.
    // The skipped bytes stay in the earlier page.
    if offset == 0 {
        0
    } else {
        bytes.iter().take(3).take_while(|&&byte| byte & 0b1100_0000 == 0b1000_0000).count()
    }
}

fn current<'a>(runs: &'a ScriptRuns, view: &OutputView) -> Option<(&'a ScriptReport, PathBuf)> {
    let report = runs.report(view.id.as_deref()?)?;
    Some((report, runs.log_path(report)?))
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<ViewState>) {
    let model = ui.global::<ScriptOutputModel>();
    model.set_log_copy(crate::server_files::server_is_elsewhere());
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        model.on_open(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let controller = controller.borrow();
            if controller.script_runs().report(id.as_str()).is_none() {
                return;
            }
            let mut view = view.borrow_mut();
            super::close_run(&ui, &mut view.scripts);
            ui.set_scripts_manage_open(false);
            view.scripts.output.open(&ui, id.as_str());
            sync(&ui, &controller, &mut view.scripts.output);
        });
    }
    {
        let (weak, view) = (ui.as_weak(), view.clone());
        model.on_close(move || {
            view.borrow_mut().scripts.output.id = None;
            if let Some(ui) = weak.upgrade() {
                ui.global::<ScriptOutputModel>().set_id("".into());
            }
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        model.on_stop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut view = view.borrow_mut();
            let Some(id) = view.scripts.output.id.as_deref() else { return };
            let mut controller = controller.borrow_mut();
            match controller.stop_script_run(id) {
                Ok(()) => super::sync_runs(&ui, &controller, &mut view.scripts),
                Err(error) => ui.global::<ScriptOutputModel>().set_error(error.into()),
            }
        });
    }
    {
        let (weak, controller) = (ui.as_weak(), controller.clone());
        model.on_dismiss_failure(move || {
            if let Some(ui) = weak.upgrade() {
                let model = ui.global::<ScriptOutputModel>();
                controller.borrow_mut().dismiss_script_failure(model.get_failure_id().as_str());
                model.set_failure_id("".into());
            }
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        model.on_open_log(move || {
            let Some(ui) = weak.upgrade() else { return };
            let controller = controller.borrow();
            let view = view.borrow();
            if let Some((_, log)) = current(controller.script_runs(), &view.scripts.output)
                && let Err(error) = crate::server_files::local_copy(&log).and_then(|log| diff_actions::desktop_open(&log))
            {
                ui.global::<ScriptOutputModel>().set_error(error.into());
            }
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        model.on_copy_output(move || {
            let controller = controller.borrow();
            let view = view.borrow();
            let Some((report, log)) = current(controller.script_runs(), &view.scripts.output) else { return };
            let (weak, id) = (weak.clone(), report.id.clone());
            std::thread::spawn(move || {
                let result = crate::server_files::read_part(&log, 0, 0).map_err(io::Error::other).and_then(|head| {
                    if head.len > COPY_LIMIT {
                        return Err(io::Error::other("Output exceeds 100 MiB. Open the log to copy it in parts."));
                    }
                    let mut bytes = Vec::new();
                    while (bytes.len() as u64) < head.len {
                        let part = crate::server_files::read_part(&log, bytes.len() as u64, head.len - bytes.len() as u64)
                            .map_err(io::Error::other)?;
                        if part.bytes.is_empty() {
                            break;
                        }
                        bytes.extend(part.bytes);
                    }
                    Ok(bytes)
                });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let model = ui.global::<ScriptOutputModel>();
                    if model.get_id().as_str() != id {
                        return;
                    }
                    match result {
                        Ok(bytes) => set_text_clipboard(&ui, &String::from_utf8_lossy(&bytes), i_slint_core::platform::Clipboard::DefaultClipboard),
                        Err(error) => model.set_error(error.to_string().into()),
                    }
                });
            });
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        model.on_ask_output(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut view = view.borrow_mut();
            let Some(chat) = view.current else { return };
            let controller = controller.borrow();
            let Some((report, log)) = current(controller.script_runs(), &view.scripts.output) else { return };
            let result = (|| {
                let context = context(report);
                let bytes = crate::server_files::read_part(&log, 0, DRAFT_BYTES + 1)?.bytes;
                let quote = if bytes.len() as u64 > DRAFT_BYTES
                    || bytes.iter().filter(|&&byte| byte == b'\n').count() >= 24
                {
                    // The log is a file of the server, not of this machine.
                    crate::server_files::note_server_place(&log);
                    draft::append_with_file(&ui, &mut view, chat, &format!("{context}\n\nOutput log:\n"), log)?;
                    String::new()
                } else {
                    let output = String::from_utf8_lossy(&bytes);
                    format!("{context}\n\nOutput:\n{output}\n\n")
                };
                Ok::<_, String>(quote)
            })();
            let model = ui.global::<ScriptOutputModel>();
            match result {
                Ok(quote) => {
                    view.scripts.output.id = None;
                    // Moving the caret calls back into draft state.
                    drop(view);
                    drop(controller);
                    model.set_id("".into());
                    ui.invoke_append_quote(quote.into());
                }
                Err(error) => model.set_error(error.into()),
            }
        });
    }
    {
        let (weak, view) = (ui.as_weak(), view.clone());
        model.on_pause_tail(move || {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(mut view) = view.try_borrow_mut() else { return };
            let output = &mut view.scripts.output;
            if output.page_end.is_none() && output.log_len > 0 {
                output.page_end = Some(output.log_len);
                ui.global::<ScriptOutputModel>().set_latest(false);
            }
        });
    }
    for earlier in [true, false] {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        let action = move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut view = view.borrow_mut();
            let output = &mut view.scripts.output;
            output.page_end = earlier.then_some(output.shown_start);
            output.last_read = None;
            sync(&ui, &controller.borrow(), output);
        };
        if earlier {
            model.on_go_earlier(action);
        } else {
            model.on_go_latest(action);
        }
    }
}

fn context(report: &ScriptReport) -> String {
    let started = report.started.with_timezone(&chrono::Local);
    let elapsed = report.finished.unwrap_or_else(chrono::Utc::now)
        .signed_duration_since(report.started).num_milliseconds().max(0);
    format!(
        "Script: {}\nCommand:\n{}\nWorkspace: {}\nStarted: {}\nDuration: {:.3} s\nStatus: {}",
        report.name,
        report.command,
        report.workspace.display(),
        started.to_rfc3339(),
        elapsed as f64 / 1000.0,
        report.status.label(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_preview_keeps_the_newest_lines_and_skips_partial_characters() {
        let output: String = (0..200).map(|line| format!("{line}\n")).collect();
        let start = preview_start(output.as_bytes(), 0, true);
        let visible = &output[start..];
        assert_eq!(visible.lines().count(), LIVE_TAIL_LINES);
        assert!(visible.starts_with("40\n"));
        assert!(visible.ends_with("199\n"));
        assert_eq!(preview_start(output.as_bytes(), 0, false), 0);

        let partial = &"🙂new line".as_bytes()[2..];
        let start = preview_start(partial, 42, false);
        assert_eq!(&partial[start..], b"new line");
    }
}
