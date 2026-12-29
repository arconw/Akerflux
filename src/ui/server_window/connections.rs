use super::{AppWindow, RefCell, Rc, SshTarget, State};
use crate::api::Profile;
use crate::server_connection::{self, StopReply};
use crate::server_startup::Startup;
use crate::ui::{ServerConnection, ServerModel, sync_rows};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::SystemTime;

pub(super) struct Connections {
    targets: Vec<SshTarget>,
    rows: Rc<VecModel<ServerConnection>>,
    changed: Option<SystemTime>,
    jobs: Vec<(SshTarget, Receiver<Update>)>,
}

enum Action {
    Read,
    Choose(bool),
    Start,
    Stop(Option<String>),
}

enum Update {
    Read(Result<bool, String>, Result<Startup, String>),
    Chosen { startup: Result<Startup, String>, error: Option<String> },
    Started(Result<(), String>),
    Stopped(Result<StopReply, String>),
}

impl Connections {
    pub(super) fn new(ui: &AppWindow) -> Self {
        let rows = Rc::new(VecModel::default());
        ui.global::<ServerModel>().set_connections(ModelRc::from(rows.clone()));
        Self { targets: Vec::new(), rows, changed: None, jobs: Vec::new() }
    }

    pub(super) fn follow(&mut self, profile: &Profile) {
        let path = connections_path(profile);
        let changed = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        if changed.is_some() && self.changed == changed {
            return;
        }
        let targets = load_connections(profile);
        if self.targets != targets {
            let rows = targets.iter().map(|target| {
                self.targets.iter().position(|old| old == target)
                    .and_then(|index| self.rows.row_data(index))
                    .unwrap_or_else(|| ServerConnection {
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

    pub(super) fn save(&mut self, profile: &Profile, index: i32, target: Option<SshTarget>) -> io::Result<()> {
        let mut saved = load_connections(profile);
        let shown = usize::try_from(index).ok().and_then(|index| self.targets.get(index));
        let position = shown.and_then(|shown| saved.iter().position(|known| known == shown));
        match (position, target) {
            (Some(index), Some(target)) => saved[index] = target,
            (None, Some(target)) => saved.push(target),
            (Some(index), None) => { saved.remove(index); }
            (None, None) => return Ok(()),
        }
        let json = serde_json::to_vec_pretty(&saved)?;
        std::fs::write(connections_path(profile), json)?;
        self.changed = None;
        self.follow(profile);
        Ok(())
    }

    fn refresh(&mut self) {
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
            Action::Read => "Reading server settings…",
            Action::Choose(_) => "Changing startup…",
            Action::Start => "Starting server…",
            Action::Stop(_) => "Stopping server…",
        }.into();
        row.error = "".into();
        row.confirm_instance = "".into();
        self.rows.set_row_data(index, row);
        let (sender, receiver) = channel();
        let server = target.clone();
        std::thread::spawn(move || {
            let result = match action {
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
            };
            let _ = sender.send(result);
        });
        self.jobs.push((target, receiver));
    }

    pub(super) fn poll(&mut self) {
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
                    Ok(Update::Chosen { startup, error }) => {
                        if let Some(error) = error {
                            row.error = error.as_str().into();
                        }
                        apply_startup(&mut row, startup);
                    }
                    Ok(Update::Started(Ok(()))) => row.server_state = "Running".into(),
                    Ok(Update::Stopped(Ok(reply))) => {
                        if reply.stopping {
                            row.server_state = "Stopped".into();
                        } else if let Some(instance) = &reply.instance {
                            row.confirm_instance = instance.as_str().into();
                        }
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

pub(super) fn wire(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    let model = ui.global::<ServerModel>();
    model.on_refresh_connections({
        let state = state.clone();
        move || {
            let mut state = state.borrow_mut();
            let profile = state.profile.clone();
            state.connections.follow(&profile);
            state.connections.refresh();
        }
    });
    model.on_choose_connection_startup({
        let state = state.clone();
        move |index, system| state.borrow_mut().connections.request(index as usize, Action::Choose(system))
    });
    model.on_start_connection({
        let state = state.clone();
        move |index| state.borrow_mut().connections.request(index as usize, Action::Start)
    });
    model.on_stop_connection({
        let state = state.clone();
        move |index| state.borrow_mut().connections.request(index as usize, Action::Stop(None))
    });
    model.on_confirm_connection_stop({
        let state = state.clone();
        move |index, confirm| {
            let mut state = state.borrow_mut();
            let connections = &mut state.connections;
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

fn connections_path(profile: &Profile) -> PathBuf {
    profile.window_settings_path().with_file_name("connections.json")
}

fn load_connections(profile: &Profile) -> Vec<SshTarget> {
    std::fs::read(connections_path(profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
