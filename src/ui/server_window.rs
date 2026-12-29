//! What a window shows about its server: the name in the title, a lost
//! connection, the Servers page in Settings with the connections the user
//! added, version checks and updates. Exit Akerflux closes the windows of
//! its server; any other loss opens a dialog that says what happened and
//! offers to start the server again or to close the window.

use super::{AppWindow, ServerConnection, ServerModel, Shared};
use crate::api::Profile;
use crate::app::Controller;
use crate::build_info::{BuildInfo, VersionMatch};
use crate::connection_check::Finding;
use crate::link::{Route, SshTarget};
use crate::server_startup::Startup;
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

struct State {
    route: Route,
    /// The profile of this window on this computer.
    profile: Profile,
    /// The server build the dialog was decided for.
    checked: Option<String>,
    waiting_idle: bool,
    /// While the local server restarts, its window stays open.
    restarting: bool,
    job: Option<Receiver<Result<Vec<String>, String>>>,
    /// Reading or changing how the server starts.
    startup: Option<Receiver<Result<Startup, String>>>,
    /// When the connections file last changed, to follow other windows.
    connections_changed: Option<std::time::SystemTime>,
    lost: Lost,
}

/// A short break of the connection only shows a notice; a longer one, the dialog.
const LOST_GRACE: Duration = Duration::from_secs(3);

/// The lost-connection dialog.
#[derive(Default)]
struct Lost {
    since: Option<Instant>,
    shown: bool,
    reason: String,
    /// Why Start the server failed, for the report.
    attempt: String,
    /// Starting the server of this computer.
    starting: Option<Receiver<Result<bool, String>>>,
    /// When the user asked to connect again.
    connecting: Option<Instant>,
    check: Option<Receiver<Finding>>,
    /// The report, for Copy logs.
    report: String,
    /// Tells a click on the app icon that this window waits for its server.
    waiting: Option<PathBuf>,
}

pub(super) fn attach(ui: &AppWindow, controller: &Shared<Controller>, route: &Route, profile: &Profile) {
    let local = matches!(route, Route::Local(_));
    let label = route.label();
    if !local {
        ui.set_server_name(label.clone().into());
    }
    let model = ui.global::<ServerModel>();
    model.set_label(label.clone().into());
    model.set_remote(!local);
    model.set_window_build(describe(&BuildInfo::current()).into());
    let state = Rc::new(RefCell::new(State {
        route: route.clone(),
        profile: profile.clone(),
        checked: None,
        waiting_idle: false,
        restarting: false,
        job: None,
        startup: None,
        connections_changed: None,
        lost: Lost::default(),
    }));
    follow_connections(ui, &mut state.borrow_mut());
    wire_callbacks(ui, controller, &state);

    let timer = Timer::default();
    let weak = ui.as_weak();
    let controller = controller.clone();
    let mut shown = String::new();
    let mut summary_at = Instant::now() - Duration::from_secs(2);
    timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        // Exit Akerflux: the windows of the server close with it.
        if controller.borrow().remote_exiting() {
            leave(&mut state.borrow_mut());
            return;
        }
        let lost = controller.borrow().remote_lost().map(str::to_owned);
        let notice = match lost {
            Some(reason) => follow_lost(&ui, &controller, &state, &label, reason),
            None => {
                found_server(&ui, &mut state.borrow_mut());
                String::new()
            }
        };
        if notice != shown {
            ui.set_startup_notice(notice.clone().into());
            shown = notice;
        }
        if summary_at.elapsed() >= Duration::from_secs(1) {
            summary_at = Instant::now();
            refresh_summary(&ui, &controller.borrow(), &state.borrow());
            check_version(&ui, &controller.borrow(), &mut state.borrow_mut(), false);
            follow_connections(&ui, &mut state.borrow_mut());
        }
        poll_job(&ui, &state);
        poll_startup(&ui, &state);
    });
    // The timer lives as long as the window.
    std::mem::forget(timer);
}

/// Follows a lost connection; returns the notice to show, if any.
fn follow_lost(ui: &AppWindow, controller: &Shared<Controller>, state: &Rc<RefCell<State>>, label: &str, reason: String) -> String {
    let mut state = state.borrow_mut();
    let since = *state.lost.since.get_or_insert_with(Instant::now);
    // Exit Akerflux on this computer, and this window missed the notice.
    if let Route::Local(server) = &state.route
        && server.exit_marker_path().exists()
    {
        leave(&mut state);
        return String::new();
    }
    // An update restarts the server and shows its own dialog.
    if state.restarting || state.job.is_some() {
        return format!("The connection to {label} is lost: {reason}. Reconnecting…");
    }
    let never_connected = controller.borrow().remote_hello().is_none();
    if !state.lost.shown && !never_connected && since.elapsed() < LOST_GRACE {
        return format!("The connection to {label} is lost: {reason}. Reconnecting…");
    }
    let model = ui.global::<ServerModel>();
    if !state.lost.shown {
        state.lost.shown = true;
        model.set_lost("lost".into());
        model.set_lost_copied(false);
        if let Route::Local(server) = &state.route {
            let path = server.waiting_window_path(std::process::id());
            if std::fs::write(&path, "").is_ok() {
                state.lost.waiting = Some(path);
            }
        }
    }
    if state.lost.reason != reason {
        model.set_lost_reason(reason.clone().into());
        state.lost.reason = reason;
    }
    let mut attempt_failed = false;
    if let Some(starting) = state.lost.starting.as_ref() {
        match starting.try_recv() {
            Ok(Ok(_)) => {
                state.lost.starting = None;
                controller.borrow_mut().reconnect_now();
                state.lost.connecting = Some(Instant::now());
                model.set_lost("connecting".into());
            }
            Ok(Err(error)) => {
                state.lost.starting = None;
                let error = format!("could not start the server: {error}");
                model.set_lost_reason(error.clone().into());
                state.lost.attempt = error;
                attempt_failed = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                state.lost.starting = None;
                attempt_failed = true;
            }
        }
    }
    // The attempt ends when no connection is under way any more.
    if let Some(at) = state.lost.connecting
        && !controller.borrow().remote_reconnecting()
        && at.elapsed() > Duration::from_millis(1500)
    {
        state.lost.connecting = None;
        state.lost.attempt = format!("Start the server did not reconnect: {}", state.lost.reason);
        attempt_failed = true;
    }
    if attempt_failed {
        model.set_lost("lost".into());
    }
    if attempt_failed || (state.lost.check.is_none() && model.get_lost_report().is_empty() && model.get_lost_status().is_empty()) {
        start_check(ui, &mut state, label, since);
    }
    if let Some(check) = state.lost.check.as_ref()
        && let Ok(finding) = check.try_recv()
    {
        state.lost.check = None;
        model.set_lost_status(finding.status.into());
        model.set_lost_not_fetched(finding.not_fetched.into());
        model.set_lost_report(finding.path.display().to_string().into());
        state.lost.report = finding.text;
    }
    String::new()
}

/// Looks at the server and writes the report beside the window's settings.
fn start_check(ui: &AppWindow, state: &mut State, label: &str, since: Instant) {
    if state.lost.check.is_some() {
        return;
    }
    let (sender, receiver) = channel();
    let route = state.route.clone();
    let (label, reason) = (label.to_owned(), state.lost.reason.clone());
    let folder = state.profile.window_settings_path().with_file_name("");
    let name = match &route {
        Route::Local(_) => "local".to_owned(),
        Route::Ssh(target) => target.host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect(),
    };
    let path = folder.join(format!("connection-{name}.log"));
    let window_log = folder.join("window.log");
    let at = chrono::Local::now() - chrono::Duration::from_std(since.elapsed()).unwrap_or_default();
    let mut lost = format!("{}, {reason}", at.format("%Y-%m-%d %H:%M:%S"));
    if !state.lost.attempt.is_empty() {
        lost.push_str(&format!("\nLast attempt: {}", state.lost.attempt));
    }
    let model = ui.global::<ServerModel>();
    model.set_lost_status(format!("Checking {label}…").into());
    model.set_lost_not_fetched("".into());
    model.set_lost_report("".into());
    model.set_lost_copied(false);
    std::thread::spawn(move || {
        use crate::connection_check::{Server, check};
        let server = match &route {
            Route::Local(profile) => Server::Local(profile),
            Route::Ssh(target) => Server::Ssh { target, profile: None },
        };
        let _ = sender.send(check(&server, &label, &lost, Some(&window_log), &path));
    });
    state.lost.check = Some(receiver);
}

/// The connection is back: the dialog closes.
fn found_server(ui: &AppWindow, state: &mut State) {
    state.restarting = false;
    if state.lost.since.is_none() {
        return;
    }
    if let Some(path) = state.lost.waiting.take() {
        let _ = std::fs::remove_file(path);
    }
    state.lost = Lost::default();
    let model = ui.global::<ServerModel>();
    model.set_lost("".into());
    model.set_lost_reason("".into());
    model.set_lost_status("".into());
    model.set_lost_not_fetched("".into());
    model.set_lost_report("".into());
}

/// Closes the window.
fn leave(state: &mut State) {
    if let Some(path) = state.lost.waiting.take() {
        let _ = std::fs::remove_file(path);
    }
    let _ = slint::quit_event_loop();
}

fn wire_callbacks(ui: &AppWindow, controller: &Shared<Controller>, state: &Rc<RefCell<State>>) {
    let model = ui.global::<ServerModel>();
    model.on_lost_start({
        let weak = ui.as_weak();
        let controller = controller.clone();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = state.borrow_mut();
            let model = ui.global::<ServerModel>();
            match state.route.clone() {
                // The server of this computer starts as the app icon starts it.
                Route::Local(server) => {
                    let (sender, receiver) = channel();
                    std::thread::spawn(move || {
                        let _ = sender.send(crate::host::ensure_running(&server, true));
                    });
                    state.lost.starting = Some(receiver);
                    model.set_lost("starting".into());
                }
                // The relay starts the server there when the machine answers;
                // other reconnects leave a stopped server alone.
                Route::Ssh(_) => {
                    controller.borrow_mut().start_server_now();
                    state.lost.connecting = Some(Instant::now());
                    model.set_lost("connecting".into());
                }
            }
        }
    });
    model.on_lost_copy({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let report = state.borrow().lost.report.clone();
            super::set_text_clipboard(&ui, &report, i_slint_core::platform::Clipboard::DefaultClipboard);
            ui.global::<ServerModel>().set_lost_copied(!report.is_empty());
        }
    });
    model.on_lost_close({
        let state = state.clone();
        move || leave(&mut state.borrow_mut())
    });
    model.on_refresh_startup({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ask_startup(&ui, &state, None);
            }
        }
    });
    model.on_choose_startup({
        let weak = ui.as_weak();
        let state = state.clone();
        move |system| {
            if let Some(ui) = weak.upgrade() {
                ask_startup(&ui, &state, Some(system));
            }
        }
    });
    model.on_open_window({
        let weak = ui.as_weak();
        let state = state.clone();
        move |host, program, profile| {
            let target = SshTarget {
                host: host.trim().to_owned(),
                program: program.trim().to_owned(),
                profile: profile.trim().to_owned(),
                ssh: Vec::new(),
            };
            if !target.host.is_empty() {
                connect(&weak, &state.borrow().profile, &target);
            }
        }
    });
    model.on_save_connection({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index, host, program, profile| {
            let Some(ui) = weak.upgrade() else { return };
            let target = SshTarget {
                host: host.trim().to_owned(),
                program: program.trim().to_owned(),
                profile: profile.trim().to_owned(),
                ssh: Vec::new(),
            };
            if target.host.is_empty() {
                return;
            }
            let shown = shown_connection(&ui, index);
            change_connections(&ui, &mut state.borrow_mut(), |connections| match shown {
                Some(shown) => match connections.iter().position(|known| same(known, &shown)) {
                    Some(position) => connections[position] = target,
                    None => connections.push(target),
                },
                None => connections.push(target),
            });
            ui.global::<ServerModel>().set_editing(-2);
        }
    });
    model.on_remove_connection({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(shown) = shown_connection(&ui, index) {
                change_connections(&ui, &mut state.borrow_mut(), |connections| {
                    if let Some(position) = connections.iter().position(|known| same(known, &shown)) {
                        connections.remove(position);
                    }
                });
            }
        }
    });
    model.on_open_local({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let local = state.borrow().profile.clone();
            let args = [OsStr::new("--profile"), local.dir().as_os_str(), OsStr::new("window")];
            if let Err(error) = spawn_self(&args, &local)
                && let Some(ui) = weak.upgrade()
            {
                ui.set_startup_notice(format!("Could not open a window: {error}").into());
            }
        }
    });
    model.on_check_update({
        let weak = ui.as_weak();
        let controller = controller.clone();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = state.borrow_mut();
            if !check_version(&ui, &controller.borrow(), &mut state, true) {
                ui.set_startup_notice("Nothing to update: the server runs this build or a newer one.".into());
            }
        }
    });
    model.on_update_now({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                start_update(&ui, &state);
            }
        }
    });
    model.on_update_when_idle({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            state.borrow_mut().waiting_idle = true;
            if let Some(ui) = weak.upgrade() {
                ui.global::<ServerModel>().set_waiting_idle(true);
            }
        }
    });
    model.on_close_dialog({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            state.borrow_mut().waiting_idle = false;
            if let Some(ui) = weak.upgrade() {
                let model = ui.global::<ServerModel>();
                model.set_waiting_idle(false);
                model.set_steps("".into());
                model.set_dialog("".into());
            }
        }
    });
}

fn refresh_summary(ui: &AppWindow, controller: &Controller, state: &State) {
    let Some(hello) = controller.remote_hello() else { return };
    let working = controller
        .remote_global()
        .map_or(hello.work_in_progress, |global| global.work_in_progress);
    let place = match &state.route {
        Route::Local(_) => "This computer".to_owned(),
        Route::Ssh(target) => format!("{} over SSH", target.host),
    };
    let summary = format!(
        "{place} · {} · build {} · {}",
        home_relative(&hello.profile),
        describe(&hello.build),
        if working == 0 { "nothing working".to_owned() } else { format!("{working} working") }
    );
    let model = ui.global::<ServerModel>();
    if model.get_summary() != summary.as_str() {
        model.set_summary(summary.into());
    }
    if model.get_working() != working as i32 {
        model.set_working(working as i32);
    }
}

/// Decides once per server build what the window says about it. Only a
/// server and a window that do not work together get the dialog. A server
/// that works with this window but runs an older build gets a quiet row in
/// Settings, and the dialog only when the user asks (`manual`). Returns
/// whether a dialog is open.
fn check_version(ui: &AppWindow, controller: &Controller, state: &mut State, manual: bool) -> bool {
    use crate::desktop_sync::{Compatibility, compatibility};
    let Some(hello) = controller.remote_hello() else { return false };
    let model = ui.global::<ServerModel>();
    if state.job.is_some() {
        return true;
    }
    if !manual && state.checked.as_deref() == Some(hello.build.commit.as_str()) {
        // "When idle" starts once nothing works on the server.
        if state.waiting_idle && model.get_working() == 0 {
            state.waiting_idle = false;
            model.set_waiting_idle(false);
            drop(model);
            start_update_locked(ui, state);
        }
        return model_dialog_open(ui);
    }
    state.checked = Some(hello.build.commit.clone());
    let window = BuildInfo::current();
    let older = hello.build.commit != window.commit
        && matches!(window.compare(&hello.build), VersionMatch::ServerOlder | VersionMatch::Unknown);
    let update = match state.route {
        Route::Local(_) => "local",
        Route::Ssh(_) => "older",
    };
    let dialog = match compatibility(hello) {
        Compatibility::WindowOutdated => "newer",
        Compatibility::ServerOutdated => update,
        Compatibility::Fits if manual && older => update,
        Compatibility::Fits => "",
    };
    model.set_server_build(describe(&hello.build).into());
    let newer = if older && compatibility(hello) == Compatibility::Fits { describe(&window) } else { String::new() };
    model.set_newer_build(newer.into());
    // The result of an update stays until the user closes it.
    if !matches!(model.get_dialog().as_str(), "done" | "failed") {
        model.set_steps("".into());
        model.set_dialog(dialog.into());
    }
    !dialog.is_empty()
}

fn model_dialog_open(ui: &AppWindow) -> bool {
    !ui.global::<ServerModel>().get_dialog().is_empty()
}

/// Reads how the server starts, or changes it, on the server's machine.
fn ask_startup(ui: &AppWindow, state: &Rc<RefCell<State>>, choice: Option<bool>) {
    let Some(calls) = crate::desktop_sync::window_calls() else { return };
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let call = match choice {
            Some(system) => crate::desktop_sync::Call::ChooseServerStartup { system },
            None => crate::desktop_sync::Call::ServerStartup,
        };
        let _ = sender.send(crate::desktop_sync::call_as::<Startup>(&*calls, call));
    });
    state.borrow_mut().startup = Some(receiver);
    let model = ui.global::<ServerModel>();
    if choice.is_some() || model.get_startup_hint().is_empty() {
        model.set_startup_hint(if choice.is_some() { "Changing…" } else { "Reading…" }.into());
    }
}

fn poll_startup(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    let received = match state.borrow().startup.as_ref() {
        Some(receiver) => receiver.try_recv(),
        None => return,
    };
    let model = ui.global::<ServerModel>();
    match received {
        Ok(Ok(startup)) => {
            state.borrow_mut().startup = None;
            model.set_startup_index(if startup.system { 0 } else { 1 });
            model.set_startup_changeable(startup.unavailable.is_none());
            // A quiet read after a failed change keeps that hint.
            if !startup.description.is_empty() {
                let hint = match &startup.unavailable {
                    Some(reason) => format!("{}; {reason}", startup.description.trim_end_matches('.')),
                    None => startup.description,
                };
                model.set_startup_hint(hint.into());
            }
        }
        Ok(Err(error)) => {
            state.borrow_mut().startup = None;
            model.set_startup_hint(format!("Unchanged: {error}").into());
            // The choice shows the state again, not the failed click.
            ask_startup_quietly(state);
        }
        Err(TryRecvError::Empty) => {}
        Err(TryRecvError::Disconnected) => state.borrow_mut().startup = None,
    }
}

/// Reads the state again and keeps the hint of a failed change.
fn ask_startup_quietly(state: &Rc<RefCell<State>>) {
    let Some(calls) = crate::desktop_sync::window_calls() else { return };
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let state = crate::desktop_sync::call_as::<Startup>(&*calls, crate::desktop_sync::Call::ServerStartup);
        let _ = sender.send(state.map(|startup| Startup { description: String::new(), ..startup }));
    });
    state.borrow_mut().startup = Some(receiver);
}

fn start_update(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    start_update_locked(ui, &mut state.borrow_mut());
}

fn start_update_locked(ui: &AppWindow, state: &mut State) {
    if state.job.is_some() {
        return;
    }
    let (sender, receiver) = channel();
    match state.route.clone() {
        Route::Ssh(target) => {
            std::thread::spawn(move || {
                let shell = crate::server_install::Shell::Ssh(target.clone());
                let _ = sender.send(crate::server_install::update_from_window(
                    &shell,
                    &target.program,
                    &target.profile,
                ));
            });
        }
        Route::Local(server) => {
            state.restarting = true;
            std::thread::spawn(move || {
                let _ = sender.send(restart_local(&server));
            });
        }
    }
    state.job = Some(receiver);
    let model = ui.global::<ServerModel>();
    model.set_steps("".into());
    model.set_dialog("updating".into());
}

/// Stops the local server and starts it again with this window's build.
fn restart_local(server: &Profile) -> Result<Vec<String>, String> {
    let program = crate::build_info::program().map_err(|error| error.to_string())?;
    let status = std::process::Command::new(&program)
        .arg("--profile")
        .arg(server.dir())
        .args(["--owner", "host", "stop", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|error| error.to_string())?;
    if !status.status.success() {
        return Err(format!(
            "the local server did not stop: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    crate::host::ensure_running(server, true)?;
    Ok(vec!["stopped the local server".into(), "started it with this build".into()])
}

fn poll_job(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    let mut state = state.borrow_mut();
    let Some(receiver) = state.job.as_ref() else { return };
    let outcome = match receiver.try_recv() {
        Ok(outcome) => outcome,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err("the update stopped".into()),
    };
    state.job = None;
    let model = ui.global::<ServerModel>();
    match outcome {
        Ok(steps) => {
            model.set_steps(steps.join("\n").into());
            model.set_dialog("done".into());
        }
        Err(error) => {
            state.restarting = false;
            model.set_steps(error.into());
            model.set_dialog("failed".into());
        }
    }
}

fn describe(build: &BuildInfo) -> String {
    let mut text = format!("{} · {}", build.version, build.short_commit());
    if build.time > 0 {
        let days = build.time / 86_400;
        let (year, month, day) = civil_from_days(days as i64);
        text.push_str(&format!(" · {year:04}-{month:02}-{day:02}"));
    }
    if build.kind == "server" {
        text.push_str(" · server only");
    }
    text
}

/// Days since 1970-01-01 to a calendar date (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn home_relative(path: &std::path::Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if path.starts_with(&home) && home.as_os_str().len() > 1 => {
            format!("~/{}", path.strip_prefix(&home).unwrap_or(path).display())
        }
        _ => path.display().to_string(),
    }
}

fn spawn_self(args: &[&OsStr], local: &Profile) -> std::io::Result<()> {
    let program = crate::build_info::program()?;
    let log = local.window_settings_path().with_file_name("window.log");
    crate::host::spawn_detached(&program, args, Some(&log))
}

/// Opens a server over SSH in a new window. A window that cannot connect
/// ends with the reason, which this window shows.
fn connect(weak: &slint::Weak<AppWindow>, local: &Profile, target: &SshTarget) {
    use std::os::unix::process::CommandExt;
    let mut args: Vec<&OsStr> =
        vec![OsStr::new("--profile"), local.dir().as_os_str(), OsStr::new("window"), OsStr::new("--ssh"), OsStr::new(&target.host)];
    if !target.program.is_empty() {
        args.extend([OsStr::new("--remote-program"), OsStr::new(&target.program)]);
    }
    if !target.profile.is_empty() {
        args.extend([OsStr::new("--remote-profile"), OsStr::new(&target.profile)]);
    }
    let log = local.window_settings_path().with_file_name("window.log");
    let started = crate::build_info::program().and_then(|program| {
        let stderr = std::fs::OpenOptions::new().create(true).append(true).open(&log)?;
        let start = stderr.metadata()?.len();
        let mut command = std::process::Command::new(program);
        command.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(stderr);
        // A session of its own: closing this window or its terminal leaves it.
        // SAFETY: setsid is async-signal-safe and uses no memory of the parent.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        command.spawn().map(|child| (child, start))
    });
    let (mut child, start) = match started {
        Ok(started) => started,
        Err(error) => {
            if let Some(ui) = weak.upgrade() {
                ui.set_startup_notice(format!("Could not open a window: {error}").into());
            }
            return;
        }
    };
    let (weak, host, started) = (weak.clone(), target.host.clone(), Instant::now());
    std::thread::spawn(move || {
        let Ok(status) = child.wait() else { return };
        // A window that ran a while did connect; how it ended is its own.
        if status.success() || started.elapsed() > Duration::from_secs(120) {
            return;
        }
        let written = std::fs::read(&log).unwrap_or_default();
        let tail = String::from_utf8_lossy(written.get(usize::try_from(start).unwrap_or(0)..).unwrap_or_default()).into_owned();
        let reason = tail.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("the window ended").trim().to_owned();
        let reason = reason.strip_prefix("akerflux: ").unwrap_or(&reason).to_owned();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_startup_notice(format!("Could not connect to {host}: {reason}").into());
        });
    });
}

fn connections_path(profile: &Profile) -> PathBuf {
    profile.window_settings_path().with_file_name("connections.json")
}

fn load_connections(profile: &Profile) -> Vec<SshTarget> {
    std::fs::read(connections_path(profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn same(a: &SshTarget, b: &SshTarget) -> bool {
    (a.host.as_str(), a.program.as_str(), a.profile.as_str()) == (b.host.as_str(), b.program.as_str(), b.profile.as_str())
}

/// The connection that row `index` of Settings shows.
fn shown_connection(ui: &AppWindow, index: i32) -> Option<SshTarget> {
    let row = ui.global::<ServerModel>().get_connections().row_data(usize::try_from(index).ok()?)?;
    Some(SshTarget { host: row.host.into(), program: row.program.into(), profile: row.profile.into(), ssh: Vec::new() })
}

/// Changes the saved connections, which other windows of this profile pick up.
fn change_connections(ui: &AppWindow, state: &mut State, change: impl FnOnce(&mut Vec<SshTarget>)) {
    let mut connections = load_connections(&state.profile);
    change(&mut connections);
    let saved = serde_json::to_vec_pretty(&connections)
        .map_err(|error| error.to_string())
        .and_then(|json| std::fs::write(connections_path(&state.profile), json).map_err(|error| error.to_string()));
    if let Err(error) = saved {
        ui.set_startup_notice(format!("Could not save the connections: {error}").into());
    }
    follow_connections(ui, state);
}

/// Shows the saved connections when the file changed, also from another window.
fn follow_connections(ui: &AppWindow, state: &mut State) {
    let path = connections_path(&state.profile);
    let changed = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok();
    if changed.is_some() && changed == state.connections_changed {
        return;
    }
    state.connections_changed = changed;
    let rows: Vec<ServerConnection> = load_connections(&state.profile)
        .iter()
        .map(|target| ServerConnection {
            host: target.host.clone().into(),
            program: target.program.clone().into(),
            profile: target.profile.clone().into(),
        })
        .collect();
    let model = ui.global::<ServerModel>();
    let current = model.get_connections();
    if current.row_count() != rows.len()
        || current.iter().zip(&rows).any(|(a, b)| a.host != b.host || a.program != b.program || a.profile != b.profile)
    {
        model.set_connections(ModelRc::from(Rc::new(VecModel::from(rows))));
    }
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn dates_come_from_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_816), (2026, 12, 29));
    }
}
