use super::{AgentConfig, AppWindow, CommandCandidate, Shared, ViewState, refresh, sync_rows};
use crate::agents::{self, AgentId, ConnectorTemplate};
use crate::app::{Controller, login_hint};
use crate::managed::{self, ManagedStatus};
use crate::store::{AgentMode, AgentSetting};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct AgentCheckOutcome {
    agent: AgentId,
    revision: u64,
    result: Result<agents::CheckSummary, String>,
}

type SignIns = Rc<RefCell<HashMap<AgentId, Arc<AtomicBool>>>>;

fn cancel_sign_in(sign_ins: &SignIns, agent: AgentId) {
    if let Some(cancel) = sign_ins.borrow_mut().remove(&agent) {
        cancel.store(true, Ordering::SeqCst);
    }
}

struct CandidateVersion {
    agent: AgentId,
    path: String,
    version: String,
    /// A candidate that a server found, which the list does not have yet.
    managed: bool,
}

fn candidate_key(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn check_on_server(
    calls: &crate::desktop_sync::Calls,
    agent: AgentId,
    command: String,
    args: String,
    env: String,
    sign_in: bool,
) -> Result<agents::CheckSummary, String> {
    let call = crate::desktop_sync::Call::ConnectorCheck { command, args, env, sign_in, agent: Some(agent) };
    crate::desktop_sync::call_as::<Result<agents::CheckSummary, String>>(&**calls, call)?
}

/// A window of a server on this machine signs in here, so it asks the server
/// to read the connector's models again. Over SSH the check already told it.
fn refresh_on_server(calls: &crate::desktop_sync::Calls, agent: AgentId) {
    let call = crate::desktop_sync::Call::RefreshModels { connectors: vec![agent] };
    if let Err(error) = crate::desktop_sync::call_as::<()>(&**calls, call) {
        eprintln!("[models] {}: {error}", agent.as_str());
    }
}

pub(super) fn agent_from_config(config: &AgentConfig) -> Option<AgentId> {
    AgentId::parse(config.id.as_str())
}

fn config_for(controller: &Controller, id: AgentId) -> Option<AgentConfig> {
    let setting = controller.agent_setting(id)?;
    let enabled = setting.is_enabled();
    let mut modes = AgentConfig::default();
    sync_modes(&mut modes, &setting);
    let mut config = AgentConfig {
        id: setting.id.into(),
        name: controller.agent_settings().name(id).into(),
        name_entry: setting.name.into(),
        template: id.display_name().into(),
        can_install: id.builtin_template().is_some(),
        cli: id.cli().into(),
        command: setting.command.into(),
        args: setting.args.into(),
        sign_in: sign_in_method(id, &setting.env).into(),
        sign_in_host: controller.server_name().unwrap_or_default().into(),
        env: setting.env.into(),
        enabled,
        steering: setting.steering,
        ..modes
    };
    detect_agent(&mut config, controller);
    if config.can_install {
        sync_managed(&mut config, controller, id);
        config.update_version = super::adapter_updates::update_version(controller, id).into();
    }
    sync_sign_in(&mut config, controller, id);
    Some(config)
}

/// Lists the known modes after the adapter's own default. A saved mode stays in
/// the list when the last session did not offer it.
fn sync_modes(config: &mut AgentConfig, setting: &AgentSetting) {
    let mut modes = vec![AgentMode { id: String::new(), name: "Adapter default".into() }];
    modes.extend(setting.modes.iter().cloned());
    if !modes.iter().any(|mode| mode.id == setting.default_mode) {
        modes.extend(setting.start_mode());
    }
    let index = modes.iter().position(|mode| mode.id == setting.default_mode);
    config.mode_index = index.unwrap_or(0) as i32;
    let set = |model: &mut ModelRc<SharedString>, values: Vec<SharedString>| {
        if !model.iter().eq(values.iter().cloned()) {
            *model = ModelRc::new(VecModel::from(values));
        }
    };
    set(&mut config.mode_ids, modes.iter().map(|mode| mode.id.as_str().into()).collect());
    set(&mut config.mode_names, modes.iter().map(|mode| mode.name.as_str().into()).collect());
}

/// Antigravity signs in from its card. The other adapters use their own CLI.
fn sign_in_method(agent: AgentId, env: &str) -> &'static str {
    if agent.builtin_template() != Some(AgentId::Antigravity) {
        return "";
    }
    let key = agents::parse_env(env).is_ok_and(|env| {
        env.iter()
            .rfind(|(name, _)| name == agents::GEMINI_KEY)
            .is_some_and(|(_, value)| !value.is_empty())
    });
    if key { "api-key" } else { "google" }
}

pub(super) fn agent_defaults(controller: &Controller) -> Vec<AgentConfig> {
    controller
        .agent_settings()
        .ids()
        .filter_map(|id| config_for(controller, id))
        .collect()
}

fn selectable(config: &AgentConfig) -> bool {
    config.enabled && !config.name.is_empty()
}

pub(super) fn choices(
    cfgs: &VecModel<AgentConfig>,
    current: Option<AgentId>,
) -> Vec<(AgentId, SharedString)> {
    let mut options = cfgs
        .iter()
        .filter(|config| selectable(config))
        .filter_map(|config| agent_from_config(&config).map(|id| (id, config.name)))
        .collect::<Vec<_>>();
    if let Some(id) = current
        && !options.iter().any(|(agent, _)| *agent == id)
    {
        let name = cfgs
            .iter()
            .find(|config| agent_from_config(config) == Some(id))
            .map_or_else(|| id.display_name().into(), |config| config.name);
        options.insert(0, (id, name));
    }
    options
}

pub(super) fn choice_names(options: &[(AgentId, SharedString)]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        options
            .iter()
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>(),
    ))
}

pub(super) fn enabled_agent_at(cfgs: &VecModel<AgentConfig>, row: usize) -> Option<AgentId> {
    cfgs.iter()
        .filter(selectable)
        .nth(row)
        .and_then(|config| agent_from_config(&config))
}

pub(super) fn sync_enabled_agents(ui: &AppWindow, cfgs: &VecModel<AgentConfig>) {
    let names = choices(cfgs, None)
        .into_iter()
        .map(|(_, name)| name)
        .collect::<Vec<_>>();
    if !ui.get_agents().iter().eq(names.iter().cloned()) {
        ui.set_agents(ModelRc::new(VecModel::from(names)));
    }
}

fn apply_managed_status(config: &mut AgentConfig, status: &ManagedStatus) {
    config.managed = status.installed;
    config.managed_version = status.version.clone().unwrap_or_default().into();
    config.install_status = status.state.clone().into();
    config.install_progress = status.progress;
    config.install_detail = status.detail.clone().into();
    config.install_can_cancel = matches!(
        status.state.as_str(),
        "downloading" | "verifying" | "installing" | "checking" | "waiting"
    );
}

fn sync_managed(config: &mut AgentConfig, controller: &Controller, agent: AgentId) {
    let status = controller.managed_status(agent);
    apply_managed_status(config, &status);
    config.own_copy = !config.command_path.is_empty()
        && !controller.is_managed_path(Path::new(config.command_path.as_str()));
    if config.own_copy && matches!(status.state.as_str(), "idle" | "installed") {
        config.install_status = "idle".into();
        config.install_detail = "This is your own copy. Akerflux does not update it.".into();
    }
}

pub(super) fn sync_configs(ui: &AppWindow, cfgs: &VecModel<AgentConfig>, controller: &Controller) {
    let mut rows = cfgs
        .iter()
        .filter_map(|mut row| {
            let agent = agent_from_config(&row)?;
            if let Some(setting) = controller.agent_settings().get(agent) {
                if row.command.as_str() != setting.command
                    || row.args.as_str() != setting.args
                    || row.env.as_str() != setting.env
                {
                    row.command = setting.command.as_str().into();
                    row.args = setting.args.as_str().into();
                    row.env = setting.env.as_str().into();
                    detect_agent(&mut row, controller);
                }
                row.name = controller.agent_settings().name(agent).into();
                row.name_entry = setting.name.as_str().into();
                row.enabled = setting.is_enabled();
                row.sign_in = sign_in_method(agent, &setting.env).into();
                row.steering = setting.steering;
                sync_modes(&mut row, setting);
            } else if controller.agent_settings().is_missing(agent) {
                return None;
            }
            if row.can_install {
                sync_managed(&mut row, controller, agent);
                row.update_version =
                    super::adapter_updates::update_version(controller, agent).into();
            }
            sync_sign_in(&mut row, controller, agent);
            Some(row)
        })
        .collect::<Vec<_>>();
    for agent in controller.agent_settings().ids() {
        if !rows.iter().any(|row| agent_from_config(row) == Some(agent))
            && let Some(row) = config_for(controller, agent)
        {
            rows.push(row);
        }
    }
    sync_rows(cfgs, rows);
    sync_enabled_agents(ui, cfgs);
}

/// Resolves the CLI and ACP command paths and derives actionable status text.
/// Finds the agent and its adapter where the chats run: here, or on the
/// server of an SSH window.
fn detect_agent(config: &mut AgentConfig, controller: &Controller) {
    config.cli_path = controller
        .server_resolve(&config.cli)
        .map(|path| path.display().to_string())
        .unwrap_or_default()
        .into();
    config.command_path = controller
        .server_resolve(&config.command)
        .map(|path| path.display().to_string())
        .unwrap_or_default()
        .into();
    let (status, detail) = if !config.command_path.is_empty() {
        (
            "ready",
            "Adapter detected. Use Test to check the connection.",
        )
    } else if !config.cli_path.is_empty() {
        (
            "no-adapter",
            "The agent is installed, but its ACP adapter was not found. Install the adapter or set the command in Settings.",
        )
    } else {
        (
            "missing",
            "Neither the agent nor its ACP adapter was found in PATH or well-known install locations. Install one or set its command in Settings.",
        )
    };
    config.status = status.into();
    config.detail = detail.into();
}

pub(super) fn sign_in_detail(agent: AgentId, command: &str, host: Option<&str>) -> String {
    let location = host.map_or_else(|| "this computer".into(), |host| format!("the server {host}"));
    let hint = if host.is_some() && agent.builtin_template() == Some(AgentId::Antigravity) {
        let binary = if Path::new(command).is_absolute() { command } else { "agy" };
        format!(
            "Run `{} acp --login` in a terminal there, then test the agent again. Or set GEMINI_API_KEY in this connector's Env.",
            shell_words::quote(binary)
        )
    } else {
        managed::login_hint_for_command(agent, command)
            .unwrap_or_else(|| login_hint(agent.builtin_template().unwrap_or(agent)).to_owned())
    };
    format!("Sign in on {location} as the system user running the adapter. {hint}")
}

fn sync_sign_in(config: &mut AgentConfig, controller: &Controller, agent: AgentId) {
    if matches!(config.status.as_str(), "checking" | "signing-in") {
        return;
    }
    if controller.connector_sign_in_required(agent) {
        config.status = "login-required".into();
        config.detail = sign_in_detail(agent, &config.command, controller.server_name().as_deref()).into();
    } else if config.status == "login-required" && controller.tracks_connector_sign_in() {
        detect_agent(config, controller);
    }
}

pub(super) fn bind(
    ui: &AppWindow,
    controller: Shared<Controller>,
    agent_configs: Rc<VecModel<AgentConfig>>,
    view: &Shared<ViewState>,
) -> Timer {
    let agent_checks = Rc::new(RefCell::new(HashMap::<AgentId, u64>::new()));
    let agent_check_result: Arc<Mutex<Vec<AgentCheckOutcome>>> = Arc::new(Mutex::new(Vec::new()));
    let candidate_versions: Arc<Mutex<Vec<CandidateVersion>>> = Arc::new(Mutex::new(Vec::new()));
    let sign_ins = SignIns::default();
    let check_timer = Timer::default();
    {
        let cfgs = agent_configs.clone();
        let checks = agent_checks.clone();
        let results = agent_check_result.clone();
        let versions = candidate_versions.clone();
        let catalog = controller.borrow().model_catalog();
        let controller = controller.clone();
        check_timer.start(
            TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let versions = versions
                    .lock()
                    .map(|mut pending| std::mem::take(&mut *pending))
                    .unwrap_or_default();
                for outcome in versions {
                    let Some((row, mut config)) = cfgs.iter().enumerate().find(|(_, config)| {
                        agent_from_config(config) == Some(outcome.agent)
                    }) else {
                        continue;
                    };
                    let mut candidates = config.command_candidates.iter().collect::<Vec<_>>();
                    match candidates.iter_mut().find(|candidate| candidate.path == outcome.path) {
                        Some(candidate) if candidate.version.as_str() == outcome.version => continue,
                        Some(candidate) => candidate.version = outcome.version.into(),
                        None => candidates.push(CommandCandidate {
                            path: outcome.path.into(),
                            version: outcome.version.into(),
                            managed: outcome.managed,
                        }),
                    }
                    config.command_candidates = ModelRc::new(VecModel::from(candidates));
                    cfgs.set_row_data(row, config);
                }
                let outcomes = results
                    .lock()
                    .map(|mut pending| std::mem::take(&mut *pending))
                    .unwrap_or_default();
                for outcome in outcomes {
                    if checks.borrow().get(&outcome.agent).copied() != Some(outcome.revision) {
                        continue;
                    }
                    let Some((row, mut config)) = cfgs.iter().enumerate().find(|(_, config)| agent_from_config(config) == Some(outcome.agent) && matches!(config.status.as_str(), "checking" | "signing-in")) else {
                        continue;
                    };
                    let mut controller = controller.borrow_mut();
                    match outcome.result {
                        Ok(check) => {
                            controller.set_connector_sign_in_required(outcome.agent, false);
                            let signed_in = config.status == "signing-in";
                            // A window asked its server from the sign-in thread.
                            if signed_in && !controller.is_remote() {
                                catalog.invalidate(outcome.agent);
                            }
                            config.status = "connected".into();
                            let agent = check.agent.as_deref().unwrap_or("unknown");
                            let methods = &check.auth_methods;
                            config.detail = if signed_in {
                                "Signed in. Chats can use this connector.".into()
                            } else if methods.is_empty() {
                                format!(
                                    "Initialize succeeded: protocol v{}, {agent}.",
                                    check.protocol_version
                                )
                                .into()
                            } else {
                                format!(
                                    "Initialize succeeded with {agent}. Sign-in methods: {}.",
                                    methods.join(", ")
                                )
                                .into()
                            };
                            println!(
                                "[acp] {}: protocol v{}, adapter {agent}, loadSession={}, {} auth method(s)",
                                config.name,
                                check.protocol_version,
                                check.load_session,
                                check.auth_methods.len()
                            );
                        }
                        Err(error) => {
                            if error == agents::SIGN_IN_REQUIRED {
                                controller.set_connector_sign_in_required(outcome.agent, true);
                                config.status = "login-required".into();
                                config.detail = sign_in_detail(outcome.agent, &config.command, controller.server_name().as_deref()).into();
                            } else {
                                config.status = "failed".into();
                                config.detail = error.as_str().into();
                                sync_sign_in(&mut config, &controller, outcome.agent);
                            }
                            println!("[acp] {}: {error}", config.name);
                        }
                    }
                    cfgs.set_row_data(row, config);
                }
            },
        );
    }

    {
        let (weak, cfgs, controller) = (ui.as_weak(), agent_configs.clone(), controller.clone());
        let checks = agent_checks.clone();
        let sign_ins = sign_ins.clone();
        let view = view.clone();
        ui.on_agent_edited(move |i, field, value| {
            let i = i as usize;
            let Some(mut a) = cfgs.row_data(i) else {
                return;
            };
            let Some(agent) = agent_from_config(&a) else {
                return;
            };
            let mut controller = controller.borrow_mut();
            let Some(mut setting) = controller.agent_setting(agent) else {
                return;
            };
            match field.as_str() {
                "name" => setting.name = value.to_string(),
                "enabled" => {
                    setting.enabled = value == "1";
                    setting.archived = false;
                }
                "command" => setting.command = value.to_string(),
                "args" => setting.args = value.to_string(),
                "env" => setting.env = value.to_string(),
                "steering" => {
                    setting.steering = value == "1";
                    a.steering = setting.steering;
                }
                "default-mode" => setting.default_mode = value.to_string(),
                _ => return,
            }
            if !matches!(field.as_str(), "name" | "steering" | "default-mode") {
                *checks.borrow_mut().entry(agent).or_insert(0) += 1;
                cancel_sign_in(&sign_ins, agent);
                detect_agent(&mut a, &controller);
                cfgs.set_row_data(i, a);
            } else if field == "steering" {
                cfgs.set_row_data(i, a);
            }
            controller.upsert_agent_setting(setting);
            if let Some(ui) = weak.upgrade() {
                sync_configs(&ui, &cfgs, &controller);
                if matches!(field.as_str(), "name" | "steering" | "default-mode") {
                    refresh(&ui, &controller, &mut view.borrow_mut());
                }
            }
        });
    }

    {
        let cfgs = agent_configs.clone();
        let controller = controller.clone();
        let results = candidate_versions.clone();
        ui.on_agent_command_focused(move |i| {
            let i = i as usize;
            let Some(mut config) = cfgs.row_data(i) else {
                return;
            };
            let Some(agent) = agent_from_config(&config) else {
                return;
            };
            if agent.builtin_template().is_none() || agent.adapter().is_empty() {
                if config.command_candidates.row_count() > 0 {
                    config.command_candidates = ModelRc::new(VecModel::default());
                    cfgs.set_row_data(i, config);
                }
                return;
            }
            let managed = controller
                .borrow()
                .managed_settings()
                .get(agent.template_key())
                .map(|install| PathBuf::from(&install.command));
            // Candidates are searched by directory; managed installs store the
            // executable itself.
            let extra = managed
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .into_iter()
                .collect::<Vec<_>>();
            // An SSH window lists what the server can run.
            let calls = controller.borrow().ssh_calls();
            if let Some(calls) = calls {
                config.command_candidates = ModelRc::new(VecModel::default());
                cfgs.set_row_data(i, config);
                let (slot, adapter) = (results.clone(), agent.adapter().to_owned());
                std::thread::spawn(move || {
                    let call = crate::desktop_sync::Call::ConnectorCandidates { adapter, extra, managed };
                    let found = crate::desktop_sync::call_as::<Vec<crate::desktop_sync::Candidate>>(&*calls, call)
                        .unwrap_or_default();
                    if let Ok(mut pending) = slot.lock() {
                        pending.extend(found.into_iter().map(|candidate| CandidateVersion {
                            agent,
                            path: candidate.path.display().to_string(),
                            version: candidate.version.unwrap_or_default(),
                            managed: candidate.managed,
                        }));
                    }
                });
                return;
            }
            let paths = agents::candidates_with(agent.adapter(), &extra);
            let managed_key = managed.as_deref().and_then(candidate_key);
            let candidates = paths
                .into_iter()
                .map(|path| {
                    let is_managed = managed_key
                        .as_ref()
                        .is_some_and(|managed| candidate_key(&path).as_ref() == Some(managed));
                    CommandCandidate {
                        path: path.display().to_string().into(),
                        version: SharedString::default(),
                        managed: is_managed,
                    }
                })
                .collect::<Vec<_>>();
            config.command_candidates = ModelRc::new(VecModel::from(candidates.clone()));
            cfgs.set_row_data(i, config);
            for candidate in candidates {
                let path = PathBuf::from(candidate.path.as_str());
                let slot = results.clone();
                std::thread::spawn(move || {
                    let Some(version) = agents::version(&path, Duration::from_secs(2)) else {
                        return;
                    };
                    if let Ok(mut pending) = slot.lock() {
                        pending.push(CandidateVersion {
                            agent,
                            path: candidate.path.to_string(),
                            version,
                            managed: candidate.managed,
                        });
                    }
                });
            }
        });
    }

    {
        let cfgs = agent_configs.clone();
        let checks = agent_checks.clone();
        let results = agent_check_result.clone();
        let controller = controller.clone();
        ui.on_agent_test(move |i| {
            let i = i as usize;
            let Some(mut config) = cfgs.row_data(i) else {
                return;
            };
            let Some(agent) = agent_from_config(&config) else {
                return;
            };
            let revision = {
                let mut checks = checks.borrow_mut();
                let revision = checks.entry(agent).or_insert(0);
                *revision += 1;
                *revision
            };
            config.status = "checking".into();
            config.detail = "Checking the ACP connection…".into();
            cfgs.set_row_data(i, config.clone());
            let command = config.command.to_string();
            let args = config.args.to_string();
            let env = config.env.to_string();
            let slot = results.clone();
            let calls = controller.borrow().ssh_calls();
            std::thread::spawn(move || {
                let result = match calls {
                    Some(calls) => check_on_server(&calls, agent, command, args, env, false),
                    None => agents::check_or_sign_in(&command, &args, &env, None),
                };
                if let Ok(mut pending) = slot.lock() {
                    pending.push(AgentCheckOutcome {
                        agent,
                        revision,
                        result,
                    });
                }
            });
        });
    }

    {
        let cfgs = agent_configs.clone();
        let checks = agent_checks.clone();
        let results = agent_check_result.clone();
        let sign_ins = sign_ins.clone();
        let controller = controller.clone();
        ui.on_agent_sign_in(move |i| {
            let i = i as usize;
            let Some(mut config) = cfgs.row_data(i) else {
                return;
            };
            let Some(agent) = agent_from_config(&config) else {
                return;
            };
            cancel_sign_in(&sign_ins, agent);
            let revision = {
                let mut checks = checks.borrow_mut();
                let revision = checks.entry(agent).or_insert(0);
                *revision += 1;
                *revision
            };
            if config.status == "signing-in" {
                let controller = controller.borrow();
                detect_agent(&mut config, &controller);
                sync_sign_in(&mut config, &controller, agent);
                cfgs.set_row_data(i, config);
                return;
            }
            config.status = "signing-in".into();
            config.detail = controller.borrow().server_name().map_or_else(
                || "Continue in your browser.".into(),
                |host| format!("Continue in the browser on the server {host}.").into(),
            );
            cfgs.set_row_data(i, config.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            sign_ins.borrow_mut().insert(agent, cancel.clone());
            let command = config.command.to_string();
            let args = config.args.to_string();
            let env = config.env.to_string();
            let slot = results.clone();
            let (calls, local_server) = {
                let control = controller.borrow();
                let local_server = control.server_has_models().ok().and(control.server_calls());
                (control.ssh_calls(), local_server)
            };
            std::thread::spawn(move || {
                // Over SSH the browser opens where the server runs; Cancel
                // here only stops waiting for it.
                let result = match &calls {
                    Some(calls) => check_on_server(calls, agent, command, args, env, true),
                    None => agents::check_or_sign_in(&command, &args, &env, Some((&cancel, agents::SIGN_IN_TIMEOUT))),
                };
                let result = if cancel.load(Ordering::SeqCst) {
                    Err(agents::CheckError::SignInCancelled.to_string())
                } else {
                    result
                };
                if result.is_ok()
                    && calls.is_none()
                    && let Some(server) = &local_server
                {
                    refresh_on_server(server, agent);
                }
                if let Ok(mut pending) = slot.lock() {
                    pending.push(AgentCheckOutcome {
                        agent,
                        revision,
                        result,
                    });
                }
            });
        });
    }

    {
        let cfgs = agent_configs.clone();
        let controller = controller.clone();
        ui.on_agent_install(move |i| {
            let i = i as usize;
            let Some(mut config) = cfgs.row_data(i) else {
                return;
            };
            let Some(agent) = agent_from_config(&config) else {
                config.install_status = "failed".into();
                config.install_detail = "This agent has no managed package.".into();
                cfgs.set_row_data(i, config);
                return;
            };
            let result = {
                let mut controller = controller.borrow_mut();
                if matches!(
                    config.install_status.as_str(),
                    "downloading" | "verifying" | "installing" | "checking" | "waiting"
                ) {
                    controller.cancel_managed_install(agent)
                } else {
                    controller.start_managed_install(agent)
                }
            };
            match result {
                Ok(status) => apply_managed_status(&mut config, &status),
                Err(error) => {
                    config.install_status = "failed".into();
                    config.install_detail = error.into();
                }
            }
            cfgs.set_row_data(i, config);
        });
    }

    {
        let cfgs = agent_configs.clone();
        let controller = controller.clone();
        ui.on_agents_rescan(move || {
            let controller = controller.borrow();
            controller.forget_resolved();
            for i in 0..cfgs.row_count() {
                if let Some(mut a) = cfgs.row_data(i)
                    && a.status != "signing-in"
                    && let Some(agent) = agent_from_config(&a)
                {
                    detect_agent(&mut a, &controller);
                    sync_sign_in(&mut a, &controller, agent);
                    cfgs.set_row_data(i, a);
                }
            }
        });
    }

    {
        let (weak, controller, cfgs) = (ui.as_weak(), controller.clone(), agent_configs.clone());
        ui.on_connector_added(move |template, name| {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(template) = ConnectorTemplate::from_key(template.as_str()) else {
                return false;
            };
            let mut controller = controller.borrow_mut();
            if controller
                .create_connector(template, name.to_string())
                .is_err()
            {
                return false;
            }
            sync_configs(&ui, &cfgs, &controller);
            true
        });
    }
    {
        let (weak, controller, cfgs) = (ui.as_weak(), controller, agent_configs);
        let view = view.clone();
        ui.on_connector_removed(move |row| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(agent) = cfgs
                .row_data(row as usize)
                .and_then(|config| agent_from_config(&config))
            else {
                return;
            };
            let mut controller = controller.borrow_mut();
            if controller.remove_connector(agent) {
                agent_checks.borrow_mut().remove(&agent);
                cancel_sign_in(&sign_ins, agent);
                let default = controller
                    .ui_settings()
                    .default_agent
                    .map(AgentId::as_str)
                    .unwrap_or_default();
                ui.set_new_thread_default_agent(default.as_ref().into());
                sync_configs(&ui, &cfgs, &controller);
                let mut view = view.borrow_mut();
                if view.import_agent == Some(agent) {
                    view.import_open = false;
                }
                refresh(&ui, &controller, &mut view);
            }
        });
    }
    check_timer
}
