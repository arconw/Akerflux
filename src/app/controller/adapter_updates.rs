//! Background discovery of newer managed adapters and the user-approved
//! update of every connector that runs them.

use super::*;
use crate::desktop_sync::Command;
use crate::managed::releases::{
    self, CHECK_INTERVAL, FetchJson, MANUAL_INTERVAL, Release, is_major, is_newer,
};
use std::collections::VecDeque;

const UPDATABLE: [AgentId; 4] = [
    AgentId::ClaudeCode,
    AgentId::Codex,
    AgentId::OpenCode,
    AgentId::Antigravity,
];

type CheckResults = Vec<(AgentId, Result<Release, String>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UpdatePhase {
    Available,
    Downloading,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UpdateState {
    Available,
    Waiting,
    Running(String),
    Installed,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdapterUpdate {
    pub agent: AgentId,
    pub installed: String,
    pub latest: String,
    pub major: bool,
    pub state: UpdateState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Never,
    Checking,
    Checked(Duration),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterUpdateView {
    pub open: bool,
    pub phase: UpdatePhase,
    pub rows: Vec<AdapterUpdate>,
    pub check: CheckState,
}

pub(super) struct AdapterUpdates {
    fetch: Option<FetchJson>,
    tx: Sender<CheckResults>,
    rx: Receiver<CheckResults>,
    checking: bool,
    attempted: Option<Instant>,
    checked: Option<Instant>,
    failed: bool,
    latest: HashMap<AgentId, Release>,
    /// Local copies used instead of release URLs.
    mirror: HashMap<String, PathBuf>,
    /// Rows of the download the user approved, empty otherwise.
    batch: Vec<AdapterUpdate>,
    queue: VecDeque<AgentId>,
}

/// Finds the newest release on the installer's thread.
pub(super) struct ReleaseLookup {
    fetch: FetchJson,
    target: crate::managed::Target,
    packages: PathBuf,
    mirror: HashMap<String, PathBuf>,
}

impl ReleaseLookup {
    /// A plan for the newest release, or `None` when `plan` is not older.
    pub(super) fn newer_than(&self, plan: &Plan) -> Option<Plan> {
        match releases::latest(plan.agent, self.target, &self.fetch) {
            Ok(release) if is_newer(&release.version, &plan.version) => {
                release_plan(&release, self.target, &self.packages, &self.mirror)
            }
            Ok(_) => None,
            Err(error) => {
                eprintln!("[updates] {}: {error}", plan.agent.display_name());
                None
            }
        }
    }
}

fn release_plan(
    release: &Release,
    target: crate::managed::Target,
    packages: &Path,
    mirror: &HashMap<String, PathBuf>,
) -> Option<Plan> {
    let mut plan = Plan::from_release(release, target, packages.join(&release.version))?;
    for artifact in &mut plan.artifacts {
        if let Some(path) = mirror.get(artifact.artifact.url) {
            artifact.source = crate::managed::download::Source::Local(path.clone());
        }
    }
    Some(plan)
}

/// Whether a connector launches exactly this package.
fn runs_package(setting: &AgentSetting, package: &ManagedInstall) -> bool {
    setting.command == package.command && setting.args == package.args
}

impl Default for AdapterUpdates {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            fetch: None,
            tx,
            rx,
            checking: false,
            attempted: None,
            checked: None,
            failed: false,
            latest: HashMap::new(),
            mirror: HashMap::new(),
            batch: Vec::new(),
            queue: VecDeque::new(),
        }
    }
}

impl Controller {
    /// Turns on release checks and starts the first one.
    pub fn enable_adapter_updates(&mut self, fetch: FetchJson) {
        self.updates.fetch = Some(fetch);
        self.check_adapter_updates(Duration::ZERO);
    }

    /// Serves a release URL from a local file, for tests and offline mirrors.
    /// The publisher digest is still verified.
    #[doc(hidden)]
    pub fn set_update_mirror(&mut self, url: impl Into<String>, path: impl Into<PathBuf>) {
        self.updates.mirror.insert(url.into(), path.into());
    }

    /// Lets installations look up the newest release without the periodic check.
    pub fn set_release_source(&mut self, fetch: FetchJson) {
        self.updates.fetch = Some(fetch);
    }

    /// What a first installation needs to find the newest release.
    pub(super) fn release_lookup(&self, template: AgentId) -> Option<ReleaseLookup> {
        Some(ReleaseLookup {
            fetch: self.updates.fetch.clone()?,
            target: crate::managed::Target::current()?,
            packages: self
                .managed_root
                .as_ref()?
                .join("agents")
                .join(template.template_key()),
            mirror: self.updates.mirror.clone(),
        })
    }

    /// Checks again when Settings → Agents opens.
    pub fn refresh_adapter_updates(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(Command::RefreshAdapterUpdates);
        }
        self.check_adapter_updates(MANUAL_INTERVAL);
    }

    fn check_adapter_updates(&mut self, min_gap: Duration) {
        let Some(fetch) = self.updates.fetch.clone() else {
            return;
        };
        if self.updates.checking
            || self
                .updates
                .attempted
                .is_some_and(|at| at.elapsed() < min_gap)
        {
            return;
        }
        let Some(target) = crate::managed::Target::current() else {
            return;
        };
        let agents = UPDATABLE
            .into_iter()
            .filter(|agent| self.managed.get(agent.template_key()).is_some())
            .collect::<Vec<_>>();
        self.updates.attempted = Some(Instant::now());
        self.updates.checking = true;
        let tx = self.updates.tx.clone();
        let spawned = thread::Builder::new()
            .name("akerflux-adapter-updates".into())
            .spawn(move || {
                let results = agents
                    .into_iter()
                    .map(|agent| (agent, releases::latest(agent, target, &fetch)))
                    .collect();
                let _ = tx.send(results);
            });
        if spawned.is_err() {
            self.updates.checking = false;
            self.updates.failed = true;
        }
        self.touch();
    }

    pub(super) fn poll_adapter_updates(&mut self) -> bool {
        let mut changed = false;
        while let Ok(results) = self.updates.rx.try_recv() {
            self.updates.checking = false;
            self.updates.failed = false;
            for (agent, result) in results {
                match result {
                    Ok(release) => {
                        self.updates.latest.insert(agent, release);
                    }
                    Err(error) => {
                        eprintln!("[updates] {}: {error}", agent.display_name());
                        self.updates.failed = true;
                    }
                }
            }
            if !self.updates.failed {
                self.updates.checked = Some(Instant::now());
            }
            changed = true;
        }
        if self
            .updates
            .attempted
            .is_some_and(|at| at.elapsed() >= CHECK_INTERVAL)
        {
            self.check_adapter_updates(CHECK_INTERVAL);
        }
        changed
    }

    /// The version a connector that runs a managed package can move to, if any.
    #[must_use]
    pub fn available_update(&self, agent: AgentId) -> Option<AdapterUpdate> {
        if let Some(updates) = self.remote_updates() {
            return updates.offered.iter().find(|update| update.agent == agent).cloned();
        }
        let template = agent.builtin_template()?;
        let package = self.managed.get(template.template_key())?;
        self.agents
            .get(agent)
            .is_some_and(|setting| runs_package(setting, package))
            .then(|| self.newer_release(template))?
    }

    fn newer_release(&self, template: AgentId) -> Option<AdapterUpdate> {
        let installed = &self.managed.get(template.template_key())?.version;
        let latest = &self.updates.latest.get(&template)?.version;
        is_newer(latest, installed).then(|| AdapterUpdate {
            agent: template,
            installed: installed.clone(),
            latest: latest.clone(),
            major: is_major(latest, installed),
            state: UpdateState::Available,
        })
    }

    fn available_updates(&self) -> Vec<AdapterUpdate> {
        UPDATABLE
            .into_iter()
            .filter(|template| {
                self.managed
                    .get(template.template_key())
                    .is_some_and(|package| {
                        self.connectors_of(*template)
                            .any(|setting| runs_package(setting, package))
                    })
            })
            .filter_map(|template| self.newer_release(template))
            .collect()
    }

    fn connectors_of(&self, template: AgentId) -> impl Iterator<Item = &AgentSetting> {
        self.agents.agents.iter().filter(move |setting| {
            AgentId::parse(&setting.id).is_some_and(|id| id.builtin_template() == Some(template))
        })
    }

    #[must_use]
    pub fn adapter_update_view(&self) -> AdapterUpdateView {
        if let Some(updates) = self.remote_updates() {
            let check = match (updates.checking, updates.failed, updates.checked_at) {
                (true, _, _) => CheckState::Checking,
                (_, true, _) => CheckState::Failed,
                (_, _, Some(at)) => {
                    let at = std::time::UNIX_EPOCH + Duration::from_secs(at);
                    CheckState::Checked(std::time::SystemTime::now().duration_since(at).unwrap_or_default())
                }
                _ => CheckState::Never,
            };
            return AdapterUpdateView { open: updates.open, phase: updates.phase, rows: updates.rows.clone(), check };
        }
        let check = if self.updates.checking {
            CheckState::Checking
        } else if self.updates.failed {
            CheckState::Failed
        } else {
            self.updates
                .checked
                .map_or(CheckState::Never, |at| CheckState::Checked(at.elapsed()))
        };
        if self.updates.batch.is_empty() {
            return AdapterUpdateView {
                open: false,
                phase: UpdatePhase::Available,
                rows: self.available_updates(),
                check,
            };
        }
        let mut rows = self.updates.batch.clone();
        for row in &mut rows {
            if matches!(row.state, UpdateState::Running(_))
                && let Some((_, job)) = self.update_job(row.agent)
            {
                row.state = UpdateState::Running(job.status.state.clone());
            }
        }
        let busy = rows
            .iter()
            .any(|row| matches!(row.state, UpdateState::Waiting | UpdateState::Running(_)));
        AdapterUpdateView {
            open: !busy,
            phase: if busy {
                UpdatePhase::Downloading
            } else {
                UpdatePhase::Failed
            },
            rows,
            check,
        }
    }

    /// The adapter updates as windows see them.
    pub(super) fn updates_mirror(&self) -> crate::desktop_sync::UpdatesMirror {
        let view = self.adapter_update_view();
        let checked_at = self.updates.checked.and_then(|at| {
            let at = std::time::SystemTime::now().checked_sub(at.elapsed())?;
            at.duration_since(std::time::UNIX_EPOCH).ok().map(|since| since.as_secs())
        });
        crate::desktop_sync::UpdatesMirror {
            open: view.open,
            phase: view.phase,
            rows: view.rows,
            checking: self.updates.checking,
            failed: self.updates.failed,
            checked_at,
            offered: self.agents.ids().filter_map(|agent| self.available_update(agent)).collect(),
        }
    }

    pub(super) fn update_job(&self, template: AgentId) -> Option<(AgentId, &ManagedJob)> {
        self.managed_jobs
            .iter()
            .find(|(agent, job)| {
                job.replaces.is_some() && agent.builtin_template() == Some(template)
            })
            .map(|(agent, job)| (*agent, job))
    }

    pub(super) fn update_for_package(
        &self,
        agent: AgentId,
        package: &ManagedInstall,
    ) -> Option<&AdapterUpdate> {
        self.agents.get(agent).filter(|setting| runs_package(setting, package))?;
        let template = agent.builtin_template()?;
        self.updates.batch.iter().find(|row| {
            row.agent == template && matches!(row.state, UpdateState::Waiting | UpdateState::Running(_))
        })
    }

    /// Downloads every available update, or retries the failed ones.
    pub fn download_adapter_updates(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(Command::DownloadAdapterUpdates);
        }
        let mut rows = self.available_updates();
        if !self.updates.batch.is_empty() {
            rows.retain(|row| self.updates.batch.iter().any(|previous| {
                previous.agent == row.agent && matches!(previous.state, UpdateState::Failed(_))
            }));
        }
        self.start_updates(rows);
    }

    /// The Update button of one agent card.
    pub fn download_adapter_update(&mut self, agent: AgentId) {
        if self.is_remote() {
            return self.fwd_unit(Command::DownloadAdapterUpdate { agent });
        }
        self.start_updates(self.available_update(agent).into_iter().collect());
    }

    fn start_updates(&mut self, mut rows: Vec<AdapterUpdate>) {
        let busy = !self.updates.queue.is_empty()
            || UPDATABLE
                .into_iter()
                .any(|agent| self.update_job(agent).is_some_and(|(_, job)| job.join.is_some()));
        if busy || rows.is_empty() {
            return;
        }
        for row in &mut rows {
            row.state = UpdateState::Waiting;
        }
        self.updates.queue = rows.iter().map(|row| row.agent).collect();
        self.updates.batch = rows;
        self.start_next_update();
    }

    fn start_next_update(&mut self) {
        while let Some(template) = self.updates.queue.pop_front() {
            match self.start_update(template) {
                Ok(()) => {
                    self.set_update_state(template, UpdateState::Running("downloading".into()));
                    return;
                }
                Err(error) => self.set_update_state(template, UpdateState::Failed(error)),
            }
        }
        if self
            .updates
            .batch
            .iter()
            .all(|row| row.state == UpdateState::Installed)
        {
            self.updates.batch.clear();
        }
        self.touch();
    }

    fn start_update(&mut self, template: AgentId) -> Result<(), String> {
        let current = self
            .managed
            .get(template.template_key())
            .cloned()
            .ok_or("the adapter is not installed by Akerflux")?;
        let release = self
            .updates
            .latest
            .get(&template)
            .cloned()
            .ok_or("no newer release is known")?;
        let target = crate::managed::Target::current().ok_or("unsupported platform")?;
        let packages = self
            .managed_root
            .as_ref()
            .ok_or("managed installation needs an Akerflux profile")?
            .join("agents")
            .join(template.template_key());
        let plan = release_plan(&release, target, &packages, &self.updates.mirror)
            .ok_or("no managed package for this platform")?;
        // The connection check runs with the environment of a connector that
        // uses the current package.
        let connectors = std::iter::once(template)
            .chain(self.agents.ids().filter(|id| {
                id.is_profile() && id.builtin_template() == Some(template)
            }))
            .filter(|id| !self.agents.is_missing(*id))
            .collect::<Vec<_>>();
        let agent = connectors
            .iter()
            .find(|id| {
                self.agents
                    .get(**id)
                    .is_some_and(|setting| setting.command == current.command)
            })
            .or_else(|| connectors.first())
            .copied()
            .ok_or("no connector uses this adapter")?;
        self.start_managed_plan_for(agent, plan, None)?;
        if let Some(job) = self.managed_jobs.get_mut(&agent) {
            job.replaces = Some(current);
        }
        Ok(())
    }

    fn set_update_state(&mut self, template: AgentId, state: UpdateState) {
        if let Some(row) = self
            .updates
            .batch
            .iter_mut()
            .find(|row| row.agent == template)
        {
            row.state = state;
        }
    }

    /// Selects the downloaded package only after it passed the check; every
    /// connector that ran the previous one moves with it and keeps its name and
    /// environment.
    pub(super) fn finish_adapter_update(
        &mut self,
        agent: AgentId,
        old: &ManagedInstall,
        result: Result<ManagedOutcome, InstallError>,
    ) {
        let Some(template) = agent.builtin_template() else {
            return;
        };
        let failure = match result {
            Err(error) => Some(error.to_string()),
            Ok(outcome) if !outcome.check.usable => {
                eprintln!(
                    "[updates] {}: {}",
                    template.display_name(),
                    outcome.check.detail
                );
                self.discard_package(&outcome.install);
                Some("connection check failed".to_owned())
            }
            Ok(outcome) => {
                let sign_in_required = outcome.check.outcome == "sign_in_required";
                let new = outcome.install;
                self.managed.upsert(new.clone());
                let moved = self
                    .connectors_of(template)
                    .filter(|setting| runs_package(setting, old))
                    .cloned()
                    .collect::<Vec<_>>();
                for setting in moved {
                    let env = if setting.env == old.env {
                        new.env.clone()
                    } else {
                        setting.env.clone()
                    };
                    self.upsert_agent_setting(AgentSetting {
                        command: new.command.clone(),
                        args: new.args.clone(),
                        env,
                        ..setting
                    });
                }
                if sign_in_required && self.agents.get(agent).is_some_and(|setting| runs_package(setting, &new)) {
                    self.set_connector_sign_in_required(agent, true);
                }
                // Earlier job results describe the replaced package.
                self.managed_jobs.retain(|id, job| {
                    id.builtin_template() != Some(template) || job.join.is_some()
                });
                None
            }
        };
        self.set_update_state(
            template,
            failure.map_or(UpdateState::Installed, UpdateState::Failed),
        );
        self.start_next_update();
    }

    /// Clears the result after the failure dialog is closed.
    pub fn dismiss_adapter_updates(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(Command::DismissAdapterUpdates);
        }
        self.updates.batch.clear();
        self.updates.queue.clear();
        self.touch();
    }

    pub fn cancel_adapter_updates(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(Command::CancelAdapterUpdates);
        }
        let running = UPDATABLE
            .into_iter()
            .filter_map(|agent| self.update_job(agent).map(|(id, _)| id))
            .collect::<Vec<_>>();
        self.updates.queue.clear();
        self.dismiss_adapter_updates();
        for agent in running {
            let _ = self.cancel_managed_install(agent);
        }
    }
}
