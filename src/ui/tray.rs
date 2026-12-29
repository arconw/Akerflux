//! The tray of the local server. The server loop runs on a Slint timer, so the
//! icon and its menu live in the server process and need no window.

use super::ServerTray;
use crate::host::HostRuntime;
use slint::{Timer, TimerMode};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Runs `runtime` with a tray icon until the server stops. Returns the runtime
/// when this session has no tray, so the caller can run it headless.
pub fn run(runtime: HostRuntime) -> Result<(), Box<HostRuntime>> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
        return Err(Box::new(runtime));
    }
    let tray = match ServerTray::new() {
        Ok(tray) => tray,
        Err(error) => {
            eprintln!("[host] could not create the tray icon: {error}");
            return Err(Box::new(runtime));
        }
    };
    let profile = runtime.server.profile().dir().to_path_buf();
    let runtime = Rc::new(RefCell::new(Some(runtime)));
    tray.on_open_window(move || open_window(&profile));
    // Exit Akerflux: the windows of this server close and the server stops.
    tray.on_exit({
        let runtime = runtime.clone();
        move || {
            if let Some(runtime) = runtime.borrow_mut().as_mut() {
                runtime.server.announce_exit();
            }
        }
    });
    let timer = Timer::default();
    {
        let runtime = runtime.clone();
        let weak = tray.as_weak();
        let mut shown = usize::MAX;
        let mut checked = Instant::now();
        timer.start(TimerMode::Repeated, Duration::from_millis(10), move || {
            let mut guard = runtime.borrow_mut();
            let running = guard.as_mut().is_some_and(HostRuntime::tick);
            if !running {
                if let Some(runtime) = guard.take() {
                    runtime.finish();
                }
                let _ = slint::quit_event_loop();
                return;
            }
            if checked.elapsed() < Duration::from_millis(500) {
                return;
            }
            checked = Instant::now();
            let working = guard.as_ref().map_or(0, HostRuntime::work_in_progress);
            if working != shown
                && let Some(tray) = weak.upgrade()
            {
                shown = working;
                tray.set_status(status_text(working).into());
            }
        });
    }
    let result = slint::run_event_loop_until_quit();
    drop(timer);
    let left = runtime.borrow_mut().take();
    match (result, left) {
        (Err(error), Some(runtime)) => {
            eprintln!("[host] the tray stopped: {error}");
            Err(Box::new(runtime))
        }
        (_, Some(runtime)) => {
            runtime.finish();
            Ok(())
        }
        (_, None) => Ok(()),
    }
}

fn status_text(working: usize) -> String {
    match working {
        0 => "Nothing is running".into(),
        1 => "1 chat or command is working".into(),
        count => format!("{count} chats or commands are working"),
    }
}

/// Opens a window for this server as a process of its own, so closing it
/// leaves the server running.
fn open_window(profile: &PathBuf) {
    let Ok(program) = crate::build_info::program() else {
        return;
    };
    let args = [
        OsStr::new("--profile"),
        profile.as_os_str(),
        OsStr::new("window"),
    ];
    if let Err(error) = crate::host::spawn_detached(&program, &args, None) {
        eprintln!("[host] could not open a window: {error}");
    }
}
