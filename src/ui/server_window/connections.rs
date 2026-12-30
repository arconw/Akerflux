//! Settings → Servers → Connections: the servers over SSH or in WSL that the
//! user added. A window of a server shows them, and so does the window of a
//! computer that runs none.

use crate::api::Profile;
use crate::link::ServerTarget;
use crate::server_connection::{self, StopReply};
use crate::server_startup::Startup;
use crate::ui::{AppWindow, ServerConnection, ServerModel, sync_rows};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

struct Connections {
    /// The profile of this window on this computer.
    local: Profile,
    targets: Vec<ServerTarget>,
    rows: Rc<VecModel<ServerConnection>>,
    changed: Option<SystemTime>,
    jobs: Vec<(ServerTarget, Receiver<Update>)>,
    /// The WSL distributions for the form, while wsl.exe lists them.
    distributions: Option<Receiver<Result<Vec<String>, String>>>,
}

enum Action {
    Read,
    Choose(bool),
    Start,
    Stop(Option<String>),
    Install,
}

enum Update {
    Read(Result<bool, String>, Result<Startup, String>),
    /// Whether the server of a distribution runs; `None` without Akerflux.
    ReadWsl(Result<Option<bool>, String>),
    Chosen { startup: Result<Startup, String>, error: Option<String> },
    Started(Result<(), String>),
    Stopped(Result<StopReply, String>),
    Installed(Result<(), String>),
}

/// Fills the list and runs what its rows ask for, for as long as the window
/// lives.
pub(in crate::ui) fn attach(ui: &AppWindow, local: &Profile) {
    let rows = Rc::new(VecModel::default());
    let model = ui.global::<ServerModel>();
    model.set_connections(ModelRc::from(rows.clone()));
    model.set_wsl_available(crate::wsl::offered());
    let state = Rc::new(RefCell::new(Connections {
        local: local.clone(),
        targets: Vec::new(),
        rows,
        changed: None,
        jobs: Vec::new(),
        distributions: None,
    }));
    state.borrow_mut().follow();
    wire(ui, &state);

    let timer = Timer::default();
    let weak = ui.as_weak();
    let mut followed_at = Instant::now();
    timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut state = state.borrow_mut();
        if followed_at.elapsed() >= Duration::from_secs(1) {
            followed_at = Instant::now();
            state.follow();
        }
        state.poll(&ui);
    });
    // The timer lives as long as the window.
    std::mem::forget(timer);
}

impl Connections {
    /// Shows the file again when another window changed it.
    fn follow(&mut self) {
        let path = connections_path(&self.local);
        let changed = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        if changed.is_some() && self.changed == changed {
            return;
        }
        let targets = load_connections(&self.local);
        if self.targets != targets {
            let rows = targets.iter().map(|target| {
                self.targets.iter().position(|old| old == target)
                    .and_then(|index| self.rows.row_data(index))
                    .unwrap_or_else(|| ServerConnection {
                        label: target.label().into(),
                        wsl: target.wsl,
                        host: target.host.clone().into(),
                        program: target.program.clone().into(),
                        profile: target.profile.clone().into(),
                        ..ServerConnection::default()
                    })
            }).collect::<Vec<_>>();
            self.targets = targets;
            sync_rows(&self.rows, rows);
        }
        self.changed = changed;
    }

    fn save(&mut self, index: i32, target: Option<ServerTarget>) -> io::Result<()> {
        let mut saved = load_connections(&self.local);
        let shown = usize::try_from(index).ok().and_then(|index| self.targets.get(index));
        let position = shown.and_then(|shown| saved.iter().position(|known| known == shown));
        match (position, target) {
            (Some(index), Some(target)) => saved[index] = target,
            (None, Some(target)) => saved.push(target),
            (Some(index), None) => { saved.remove(index); }
            (None, None) => return Ok(()),
        }
        let json = serde_json::to_vec_pretty(&saved)?;
        self.local.ensure_dir()?;
        std::fs::write(connections_path(&self.local), json)?;
        self.changed = None;
        self.follow();
        Ok(())
    }

    fn refresh(&mut self) {
        self.follow();
        for index in 0..self.targets.len() {
            self.request(index, Action::Read);
        }
    }

    fn request(&mut self, index: usize, action: Action) {
        let Some(target) = self.targets.get(index) else { return };
        let Some(mut row) = self.rows.row_data(index) else { return };
        if self.jobs.iter().any(|(pending, _)| pending == target) {
            return;
        }
        let target = target.clone();
        row.progress = match action {
            Action::Read => "Reading server settings…".into(),
            Action::Choose(_) => "Changing startup…".into(),
            Action::Start => "Starting server…".into(),
            Action::Stop(_) => "Stopping server…".into(),
            Action::Install => format!("Installing the server in {}…", target.host).into(),
        };
        row.error = "".into();
        row.confirm_instance = "".into();
        self.rows.set_row_data(index, row);
        let (sender, receiver) = channel();
        let server = target.clone();
        std::thread::spawn(move || {
            let result = match action {
                Action::Read if server.wsl => Update::ReadWsl(read_wsl(&server)),
                Action::Read => Update::Read(server_connection::running(&server), server_connection::startup(&server, None)),
                Action::Choose(system) => match server_connection::startup(&server, Some(system)) {
                    Ok(startup) => Update::Chosen { startup: Ok(startup), error: None },
                    Err(error) => Update::Chosen {
                        startup: server_connection::startup(&server, None),
                        error: Some(format!("Could not change startup: {error}")),
                    },
                },
                Action::Start => Update::Started(server_connection::start(&server)),
                Action::Stop(instance) => Update::Stopped(server_connection::stop(&server, instance.as_deref())),
                Action::Install => Update::Installed(crate::server_install::install_in_wsl(&server).map(drop)),
            };
            let _ = sender.send(result);
        });
        self.jobs.push((target, receiver));
    }

    fn poll(&mut self, ui: &AppWindow) {
        self.poll_distributions(ui);
        let mut installed = Vec::new();
        self.jobs.retain(|(target, receiver)| {
            let received = receiver.try_recv();
            if matches!(received, Err(TryRecvError::Empty)) {
                return true;
            }
            // Apply the reply to its original target, even if rows moved.
            for (index, _) in self.targets.iter().enumerate().filter(|(_, known)| *known == target) {
                let Some(mut row) = self.rows.row_data(index) else { continue };
                row.progress = "".into();
                match &received {
                    Ok(Update::Read(running, startup)) => {
                        row.server_state = match running {
                            Ok(true) => "Running",
                            Ok(false) => "Stopped",
                            Err(_) => "",
                        }.into();
                        apply_startup(&mut row, startup);
                        if let Err(error) = running {
                            row.error = error.as_str().into();
                        }
                    }
                    Ok(Update::ReadWsl(found)) => apply_wsl(&mut row, target, found),
                    Ok(Update::Chosen { startup, error }) => {
                        if let Some(error) = error {
                            row.error = error.as_str().into();
                        }
                        apply_startup(&mut row, startup);
                    }
                    Ok(Update::Started(Ok(()))) => apply_state(&mut row, target, "Running"),
                    Ok(Update::Stopped(Ok(reply))) => {
                        if reply.stopping {
                            apply_state(&mut row, target, "Stopped");
                        } else if let Some(instance) = &reply.instance {
                            row.confirm_instance = instance.as_str().into();
                        }
                    }
                    Ok(Update::Installed(Ok(()))) => {
                        row.missing = false;
                        row.startup_hint = "".into();
                        installed.push(index);
                    }
                    Ok(Update::Installed(Err(error))) => {
                        row.error = format!("Could not install the server: {error}").into();
                    }
                    Ok(Update::Started(Err(error)) | Update::Stopped(Err(error))) => {
                        row.error = error.as_str().into();
                    }
                    Err(_) => row.error = "The server request ended without a reply.".into(),
                }
                self.rows.set_row_data(index, row);
            }
            false
        });
        for index in installed {
            self.request(index, Action::Read);
        }
    }

    fn list_distributions(&mut self, ui: &AppWindow) {
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let _ = sender.send(crate::wsl::distributions());
        });
        self.distributions = Some(receiver);
        let model = ui.global::<ServerModel>();
        model.set_distributions(ModelRc::default());
        model.set_distributions_hint("Looking for WSL distributions…".into());
    }

    fn poll_distributions(&mut self, ui: &AppWindow) {
        let Some(receiver) = &self.distributions else { return };
        let found = match receiver.try_recv() {
            Ok(found) => found,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("wsl.exe did not answer".into()),
        };
        self.distributions = None;
        let model = ui.global::<ServerModel>();
        if !model.get_form_wsl() {
            return;
        }
        let (mut names, hint) = match found {
            Ok(names) if names.is_empty() => (
                names,
                "No WSL distribution found. Install one with wsl --install, then choose WSL again.".to_owned(),
            ),
            Ok(names) => (names, String::new()),
            Err(error) => (Vec::new(), format!("No WSL distribution found: {error}")),
        };
        // The connection being edited keeps its distribution, listed or not.
        let chosen = model.get_host().to_string();
        if !chosen.is_empty() && !names.contains(&chosen) {
            names.push(chosen.clone());
        }
        let index = names.iter().position(|name| *name == chosen).unwrap_or(0);
        model.set_host(names.get(index).map(String::as_str).unwrap_or_default().into());
        model.set_distributions(ModelRc::new(VecModel::from(
            names.into_iter().map(SharedString::from).collect::<Vec<_>>(),
        )));
        model.set_distribution_index(index as i32);
        model.set_distributions_hint(hint.into());
    }
}

/// `Ok(None)` when the distribution has no Akerflux.
fn read_wsl(server: &ServerTarget) -> Result<Option<bool>, String> {
    if !server_connection::installed(server)? {
        return Ok(None);
    }
    let running = server_connection::running(server)?;
    // It may run as a service that began with the distribution.
    if running {
        server.keep_running();
    }
    Ok(Some(running))
}

fn apply_wsl(row: &mut ServerConnection, target: &ServerTarget, found: &Result<Option<bool>, String>) {
    row.missing = matches!(found, Ok(None));
    match found {
        Ok(Some(running)) => apply_state(row, target, if *running { "Running" } else { "Stopped" }),
        Ok(None) => {
            row.server_state = "".into();
            let place = match target.program.trim() {
                "" => "~/.local/bin",
                program => program,
            };
            row.startup_hint = format!(
                "No Akerflux server in {}. Install it from the latest release into {place} there.",
                target.host
            ).into();
        }
        Err(error) => {
            row.server_state = "".into();
            row.startup_hint = "".into();
            row.error = error.as_str().into();
        }
    }
}

/// Whether the server of a row runs, and in WSL what that means.
fn apply_state(row: &mut ServerConnection, target: &ServerTarget, state: &str) {
    row.server_state = state.into();
    if target.wsl {
        row.startup_hint = if state == "Running" {
            format!("Akerflux keeps {} running while the server runs, with the window closed too.", target.host).into()
        } else {
            "Starts when a window connects.".into()
        };
    }
}

fn apply_startup(row: &mut ServerConnection, result: &Result<Startup, String>) {
    match result {
        Ok(startup) => {
            row.startup_system = startup.system;
            row.startup_changeable = startup.unavailable.is_none();
            row.startup_hint = match &startup.unavailable {
                Some(reason) => format!("Startup setting unavailable: {reason}").into(),
                None => startup.description.as_str().into(),
            };
        }
        Err(error) => {
            row.startup_changeable = false;
            row.startup_hint = "".into();
            if row.error.is_empty() {
                row.error = error.as_str().into();
            }
        }
    }
}

fn wire(ui: &AppWindow, state: &Rc<RefCell<Connections>>) {
    let model = ui.global::<ServerModel>();
    model.on_save_connection({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index, wsl, host, program, profile| {
            let Some(ui) = weak.upgrade() else { return };
            let target = ServerTarget {
                host: host.trim().to_owned(),
                program: program.trim().to_owned(),
                profile: profile.trim().to_owned(),
                ssh: Vec::new(),
                wsl,
            };
            if target.host.is_empty() {
                return;
            }
            if let Err(error) = state.borrow_mut().save(index, Some(target)) {
                ui.set_startup_notice(format!("Could not save the connections: {error}").into());
            }
            ui.global::<ServerModel>().set_editing(-2);
        }
    });
    model.on_remove_connection({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            if let Err(error) = state.borrow_mut().save(index, None) {
                ui.set_startup_notice(format!("Could not save the connections: {error}").into());
            }
        }
    });
    model.on_open_connection({
        let weak = ui.as_weak();
        let state = state.clone();
        move |index| {
            let state = state.borrow();
            if let Some(target) = state.targets.get(index as usize) {
                connect(&weak, &state.local, target);
            }
        }
    });
    model.on_list_distributions({
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().list_distributions(&ui);
            }
        }
    });
    model.on_refresh_connections({
        let state = state.clone();
        move || state.borrow_mut().refresh()
    });
    model.on_choose_connection_startup({
        let state = state.clone();
        move |index, system| state.borrow_mut().request(index as usize, Action::Choose(system))
    });
    model.on_start_connection({
        let state = state.clone();
        move |index| state.borrow_mut().request(index as usize, Action::Start)
    });
    model.on_stop_connection({
        let state = state.clone();
        move |index| state.borrow_mut().request(index as usize, Action::Stop(None))
    });
    model.on_install_connection({
        let state = state.clone();
        move |index| state.borrow_mut().request(index as usize, Action::Install)
    });
    model.on_confirm_connection_stop({
        let state = state.clone();
        move |index, confirm| {
            let mut connections = state.borrow_mut();
            let index = index as usize;
            if let Some(mut row) = connections.rows.row_data(index)
                && !row.confirm_instance.is_empty()
            {
                if confirm {
                    connections.request(index, Action::Stop(Some(row.confirm_instance.to_string())));
                } else {
                    row.confirm_instance = "".into();
                    connections.rows.set_row_data(index, row);
                }
            }
        }
    });
}

/// Opens a server over SSH or in WSL in a new window. A window that cannot
/// connect ends with the reason, which this window shows.
fn connect(weak: &slint::Weak<AppWindow>, local: &Profile, target: &ServerTarget) {
    let option = if target.wsl { "--wsl" } else { "--ssh" };
    let mut args: Vec<&OsStr> =
        vec![OsStr::new("--profile"), local.dir().as_os_str(), OsStr::new("window"), OsStr::new(option), OsStr::new(&target.host)];
    if !target.program.is_empty() {
        args.extend([OsStr::new("--remote-program"), OsStr::new(&target.program)]);
    }
    if !target.profile.is_empty() {
        args.extend([OsStr::new("--remote-profile"), OsStr::new(&target.profile)]);
    }
    let log = local.window_settings_path().with_file_name("window.log");
    let started = crate::build_info::program().and_then(|program| {
        local.ensure_dir()?;
        let stderr = std::fs::OpenOptions::new().create(true).append(true).open(&log)?;
        let start = stderr.metadata()?.len();
        let mut command = std::process::Command::new(program);
        command.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(stderr);
        detach(&mut command);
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
    let (weak, name, started) = (weak.clone(), target.label(), Instant::now());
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
            ui.set_startup_notice(format!("Could not connect to {name}: {reason}").into());
        });
    });
}

/// The new window stays when this one or its terminal closes.
fn detach(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A session of its own.
        // SAFETY: setsid is async-signal-safe and uses no memory of the parent.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A console of its own that stays hidden, also for its wsl.exe.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
}

fn connections_path(profile: &Profile) -> PathBuf {
    profile.window_settings_path().with_file_name("connections.json")
}

fn load_connections(profile: &Profile) -> Vec<ServerTarget> {
    std::fs::read(connections_path(profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
