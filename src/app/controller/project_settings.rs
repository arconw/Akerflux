use super::{Controller, RuntimeState};
use crate::domain::{ChatState, HostPromptOutcome, ThreadId, ThreadStatus};
use crate::mcp::connections::{Connection, ConnectionInput, Connections};
use crate::store::{
    AccessSettings, GitSettings, PermissionRule, ProjectSettings, ScopedSettings, SkillsSettings,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct InitialEntries {
    mcp_enabled: BTreeMap<String, bool>,
    skill_enabled: BTreeMap<String, bool>,
    mcp_connections: Vec<ConnectionInput>,
    skills: Vec<crate::skills::Skill>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum SettingsScope {
    Global,
    Folder(PathBuf),
    Agent(ThreadId),
}

impl Controller {
    pub(crate) fn initial_subagent_settings(
        &self,
        parent: ThreadId,
        value: Option<&serde_json::Value>,
    ) -> Result<ScopedSettings, String> {
        let Some(value) = value else {
            return Ok(ScopedSettings::default());
        };
        let entries: InitialEntries =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        let scope = SettingsScope::Folder(
            self.thread(parent)
                .ok_or("Parent chat is unavailable.")?
                .workspace
                .clone(),
        );
        if !entries.mcp_enabled.is_empty() {
            let registry = self.mcp_connections()?;
            let available = self.mcp_for_scope(&scope, &registry);
            if entries
                .mcp_enabled
                .keys()
                .any(|id| !available.iter().any(|entry| entry.id == *id))
            {
                return Err("The initial configuration names an unknown MCP connection.".into());
            }
        }
        let skills = self.skills_for_scope(&scope);
        if entries
            .skill_enabled
            .keys()
            .any(|name| skills.skill(name).is_none())
        {
            return Err("The initial configuration names an unknown skill.".into());
        }
        let mut settings = ScopedSettings {
            mcp_enabled: entries.mcp_enabled,
            skill_enabled: entries.skill_enabled,
            ..Default::default()
        };
        for connection in entries.mcp_connections {
            settings.mcp.save_scoped_entry(None, connection, "agent-")?;
        }
        for skill in entries.skills {
            settings
                .skills
                .add(&skill.name, &skill.description, &skill.body, skill.enabled)
                .map_err(|error| error.to_string())?;
        }
        Ok(settings)
    }
    /// The shared permission presets of the profile.
    pub(crate) fn permission_presets(&self) -> Result<crate::store::PermissionPresets, String> {
        if let Some(calls) = self.server_calls() {
            return crate::desktop_sync::call_as(&*calls, crate::desktop_sync::Call::PermissionPresets);
        }
        crate::store::PermissionPresets::load(&self.permission_presets_path()?)
    }

    pub(crate) fn save_permission_presets(&self, presets: &crate::store::PermissionPresets) -> Result<(), String> {
        if let Some(calls) = self.server_calls() {
            let call = crate::desktop_sync::Call::SavePermissionPresets { presets: presets.clone() };
            return crate::desktop_sync::call_as(&*calls, call);
        }
        presets.save(&self.permission_presets_path()?)
    }

    fn permission_presets_path(&self) -> Result<PathBuf, String> {
        Ok(self
            .profile_dir()
            .ok_or("No application profile is configured.")?
            .join("config")
            .join(crate::store::PERMISSION_PRESETS_FILE))
    }

    pub(crate) fn project_settings(&self) -> Result<&ProjectSettings, String> {
        self.project_settings.as_ref().map_err(Clone::clone)
    }

    pub(crate) fn supports_project_git_settings(&self) -> bool {
        !self.is_remote()
            || self.remote_hello().is_some_and(|hello| {
                hello.protocol >= crate::desktop_sync::PROJECT_GIT_PROTOCOL
            })
    }

    pub(crate) fn project_git_settings(&self, workspace: &Path) -> GitSettings {
        self.project_settings()
            .ok()
            .and_then(|projects| projects.git.get(&ProjectSettings::workspace_key(workspace)))
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn set_project_git_settings(
        &mut self,
        workspace: &Path,
        settings: GitSettings,
    ) -> Result<(), String> {
        if !self.supports_project_git_settings() {
            return Err("Update the server to edit project Git settings.".into());
        }
        if self.is_remote() {
            return self.fwd(crate::desktop_sync::Command::SetProjectGitSettings {
                workspace: workspace.to_owned(),
                settings,
            });
        }
        let project = ProjectSettings::workspace_key(workspace);
        let mut projects = self.project_settings()?.clone();
        if projects.git.get(&project).cloned().unwrap_or_default() == settings {
            return Ok(());
        }
        if settings == GitSettings::default() {
            projects.git.remove(&project);
        } else {
            projects.git.insert(project.clone(), settings);
        }
        self.save_projects(projects)?;
        self.notify_project_git_settings(&project);
        self.touch();
        Ok(())
    }

    fn notify_project_git_settings(&mut self, project: &Path) {
        const UPDATE: &str = "[Akerflux] The project Git settings have changed. Follow the current Git settings for your work.";
        let ChatState { threads, ids, .. } = &mut self.chat;
        let mut started = Vec::new();
        for thread in threads {
            let connected = thread.active_segment
                .and_then(|id| self.workers.get(&id))
                .is_some_and(|worker| worker.state == RuntimeState::Alive);
            if (!connected && thread.status != ThreadStatus::Running)
                || thread.dispatch_paused
                || self.agents.is_missing(thread.agent)
                || ProjectSettings::workspace_key(&thread.workspace) != project
                || thread.queue.iter().any(|entry| entry.host && entry.text == UPDATE)
            {
                continue;
            }
            let start_now = thread.queue.is_empty() && !self.pending_cli.contains_key(&thread.id);
            if let HostPromptOutcome::Started(effect) =
                thread.deliver_host_prompt(ids, UPDATE.into(), "", "", start_now)
            {
                started.push(effect);
            }
        }
        for effect in started {
            self.dispatch(effect);
        }
    }

    pub(super) fn project_git_hint(&self, workspace: &Path) -> String {
        let settings = self.project_git_settings(workspace);
        let mut hint = String::from(
            "[Akerflux] Project Git settings\nCommit the work you complete in this project without asking for confirmation. Follow any instructions for the current task. Apply each operation's rules when you perform that operation.",
        );
        hint.push_str(if settings.commit_body {
            " Include a subject and a body in commit messages."
        } else {
            " Use a subject line only, apart from any enabled attribution trailer."
        });
        hint.push_str(if settings.attribution {
            " Add a Co-Authored-By trailer with your agent attribution identity."
        } else {
            " Leave AI mentions and AI co-author trailers out of commit messages."
        });
        for (operation, rules) in [
            ("Commit", settings.commit_rules),
            ("Push", settings.push_rules),
            ("Release", settings.release_rules),
        ] {
            if !rules.trim().is_empty() {
                hint.push_str(&format!("\n\n{operation} rules\n{}", rules.trim()));
            }
        }
        hint
    }

    pub(crate) fn scoped_settings(&self, scope: &SettingsScope) -> Option<&ScopedSettings> {
        match scope {
            SettingsScope::Global => None,
            SettingsScope::Folder(path) => self.project_settings().ok()?.folder(path),
            SettingsScope::Agent(id) => self.thread(*id).map(|thread| &thread.scoped_settings),
        }
    }

    pub(crate) fn update_settings<T>(
        &mut self,
        scope: &SettingsScope,
        update: impl FnOnce(&mut ScopedSettings) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.is_remote() {
            // A window changes its copy and sends the result to the server.
            let mut settings = match scope {
                SettingsScope::Global => ScopedSettings {
                    access: self.project_settings()?.access.clone(),
                    ..Default::default()
                },
                SettingsScope::Folder(path) => self.project_settings()?.folder(path).cloned().unwrap_or_default(),
                SettingsScope::Agent(id) => {
                    self.thread(*id).ok_or("The chat is unavailable.")?.scoped_settings.clone()
                }
            };
            let value = update(&mut settings)?;
            let command = crate::desktop_sync::Command::ReplaceSettings { scope: scope.clone(), settings };
            self.fwd::<serde_json::Value>(command)?;
            return Ok(value);
        }
        let value = match scope {
            SettingsScope::Global => {
                let mut settings = ScopedSettings {
                    access: self.project_settings()?.access.clone(),
                    ..Default::default()
                };
                let value = update(&mut settings)?;
                let mut projects = self.project_settings()?.clone();
                projects.access = settings.access;
                self.save_projects(projects)?;
                value
            }
            SettingsScope::Folder(path) => {
                let mut projects = self.project_settings()?.clone();
                let key = ProjectSettings::workspace_key(path);
                let settings = projects.folders.entry(key.clone()).or_default();
                let value = update(settings)?;
                if settings.is_empty() {
                    projects.folders.remove(&key);
                }
                self.save_projects(projects)?;
                value
            }
            SettingsScope::Agent(id) => {
                let thread = self
                    .chat
                    .thread_mut(*id)
                    .ok_or("The chat is unavailable.")?;
                let previous = thread.scoped_settings.clone();
                let mut settings = previous.clone();
                let value = update(&mut settings)?;
                if settings.access != previous.access {
                    settings.access.configured = true;
                }
                thread.scoped_settings = settings;
                self.touch();
                if let Err(error) = self.persist_now() {
                    if let Some(thread) = self.chat.thread_mut(*id) {
                        thread.scoped_settings = previous;
                    }
                    return Err(error);
                }
                value
            }
        };
        self.mcp_revision = self.mcp_revision.wrapping_add(1);
        self.touch();
        Ok(value)
    }

    fn save_projects(&mut self, projects: ProjectSettings) -> Result<(), String> {
        if let Some(profile) = self.profile_dir() {
            projects.save(profile)?;
        }
        self.project_settings = Ok(projects);
        Ok(())
    }

    fn scope_chain(&self, scope: &SettingsScope) -> [Option<&ScopedSettings>; 2] {
        let projects = self.project_settings().ok();
        match scope {
            SettingsScope::Global => [None, None],
            SettingsScope::Folder(path) => {
                [projects.and_then(|projects| projects.folder(path)), None]
            }
            SettingsScope::Agent(id) => self.thread(*id).map_or([None, None], |thread| {
                [
                    projects.and_then(|projects| projects.folder(&thread.workspace)),
                    Some(&thread.scoped_settings),
                ]
            }),
        }
    }

    pub(crate) fn inherited_access_rule(&self, id: ThreadId, action: &str) -> PermissionRule {
        self.access_decision(id, action).0
    }

    pub(crate) fn allows_profile_operation(&self, id: ThreadId, action: &str) -> bool {
        self.access_decision(id, action) == (PermissionRule::Allow, true)
    }

    pub(crate) fn allows_model_edits(&self, id: ThreadId) -> bool {
        self.thread(id).is_some_and(|thread| thread.allow_model_edits)
    }

    pub(crate) fn set_model_edits(&mut self, id: ThreadId, allow: bool) -> Result<(), String> {
        let thread = self.chat.thread_mut(id).ok_or("The chat is unavailable.")?;
        let previous = std::mem::replace(&mut thread.allow_model_edits, allow);
        if previous == allow {
            return Ok(());
        }
        self.touch();
        if let Err(error) = self.persist_now() {
            if let Some(thread) = self.chat.thread_mut(id) {
                thread.allow_model_edits = previous;
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn allows_all(&self, scope: &SettingsScope) -> bool {
        let [folder, agent] = self.scope_chain(scope);
        if matches!(scope, SettingsScope::Agent(id) if self.thread(*id).is_none()) {
            return false;
        }
        agent.and_then(|settings| settings.access.allow_all)
            .or_else(|| folder.and_then(|settings| settings.access.allow_all))
            .or_else(|| self.access_settings(&SettingsScope::Global).ok()?.allow_all)
            == Some(true)
    }

    fn access_decision(&self, id: ThreadId, action: &str) -> (PermissionRule, bool) {
        let scope = SettingsScope::Agent(id);
        let [folder, agent] = self.scope_chain(&scope);
        let global = self.access_settings(&SettingsScope::Global).ok();
        let layers = [agent.map(|s| &s.access), folder.map(|s| &s.access), global.as_ref()];
        if let Some(rule) = layers.into_iter().flatten().find_map(|layer| layer.rule(action)) {
            return (rule, true);
        }
        if self.allows_all(&scope) {
            // Managing active global MCP connections requires the global
            // profile's allowance as well as the caller's effective setting.
            let profile_allows_all = global.is_some_and(|layer| layer.allow_all == Some(true))
                && [folder, agent].into_iter().flatten().all(|layer| layer.access.allow_all != Some(false));
            return (PermissionRule::Allow, profile_allows_all);
        }
        (PermissionRule::Default, false)
    }

    /// Puts an unsaved test controller in manual approval mode.
    #[cfg(test)]
    pub(crate) fn require_approvals(&mut self) {
        if let Ok(settings) = &mut self.project_settings {
            settings.access.allow_all = Some(false);
        }
    }

    pub(crate) fn access_settings(&self, scope: &SettingsScope) -> Result<AccessSettings, String> {
        match scope {
            SettingsScope::Global => {
                let mut access = self.project_settings()?.access.clone();
                // Allow all is on until the user turns it off. Global rules
                // written without it stay in force.
                access.allow_all = access.allow_all.or(Some(access.rules.is_empty()));
                Ok(access)
            }
            _ => Ok(self
                .scoped_settings(scope)
                .map(|s| s.access.clone())
                .unwrap_or_default()),
        }
    }

    /// What a scope shows and follows before it has choices of its own: the
    /// nearest customized level above it, ending at the global settings.
    pub(crate) fn inherited_access(&self, scope: &SettingsScope) -> Result<AccessSettings, String> {
        if let SettingsScope::Agent(id) = scope
            && let Some(thread) = self.thread(*id)
        {
            let folder =
                self.access_settings(&SettingsScope::Folder(thread.workspace.clone()))?;
            if folder.allow_all.is_some() || !folder.rules.is_empty() {
                return Ok(folder);
            }
        }
        self.access_settings(&SettingsScope::Global)
    }

    pub(crate) fn mcp_for_scope(
        &self,
        scope: &SettingsScope,
        global: &Connections,
    ) -> Vec<Connection> {
        if !matches!(scope, SettingsScope::Global) && self.project_settings.is_err() {
            return Vec::new();
        }
        let mut entries: BTreeMap<_, _> = global
            .entries
            .iter()
            .map(|entry| (entry.id.clone(), entry.clone()))
            .collect();
        for layer in self.scope_chain(scope).into_iter().flatten() {
            entries.extend(
                layer
                    .mcp
                    .entries
                    .iter()
                    .map(|entry| (entry.id.clone(), entry.clone())),
            );
            for (id, enabled) in &layer.mcp_enabled {
                if let Some(entry) = entries.get_mut(id) {
                    entry.input.enabled_for_all = *enabled;
                }
            }
        }
        if let SettingsScope::Agent(id) = scope
            && let Some(thread) = self.thread(*id)
        {
            for id in &thread.mcp_connections {
                if !thread.scoped_settings.mcp_enabled.contains_key(id)
                    && let Some(entry) = entries.get_mut(id)
                {
                    entry.input.enabled_for_all = true;
                }
            }
        }
        entries.into_values().collect()
    }

    pub(crate) fn skills_for_scope(&self, scope: &SettingsScope) -> SkillsSettings {
        if !matches!(scope, SettingsScope::Global) && self.project_settings.is_err() {
            return SkillsSettings::default();
        }
        let mut entries: BTreeMap<_, _> = self
            .skills
            .skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.clone()))
            .collect();
        let mut shared = self.shared_skills(scope);
        for layer in self.scope_chain(scope).into_iter() {
            // The approved skills of the project come right after its folder
            // settings, whose switches still turn them off.
            let shared = std::mem::take(&mut shared);
            let Some(layer) = layer else {
                entries.extend(shared.into_iter().map(|skill| (skill.name.clone(), skill)));
                continue;
            };
            entries.extend(
                layer
                    .skills
                    .skills
                    .iter()
                    .map(|skill| (skill.name.clone(), skill.clone())),
            );
            entries.extend(shared.into_iter().map(|skill| (skill.name.clone(), skill)));
            for (name, enabled) in &layer.skill_enabled {
                if let Some(skill) = entries.get_mut(name) {
                    skill.enabled = *enabled;
                }
            }
        }
        SkillsSettings {
            skills: entries.into_values().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentId;
    use crate::mcp::connections::{ConnectionConfig, ConnectionInput};
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn allow_all_is_on_at_the_top_and_folders_inherit_it_until_changed() {
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&scratch).unwrap();
        let directory = tempfile::tempdir_in(scratch).unwrap();
        let project_path = directory.path().join("project");
        std::fs::create_dir(&project_path).unwrap();
        let profile = crate::api::Profile::new(directory.path().join("profile"));
        let launch: crate::app::LaunchProvider =
            Arc::new(|_| Err(crate::agents::LaunchError::MissingCommand));
        let mut controller = Controller::load(Some(profile.store()), launch);
        let chat = controller.create_thread(AgentId::Codex, &project_path);
        let folder = SettingsScope::Folder(project_path);

        assert!(controller.allows_profile_operation(chat, "threads.delete"));
        assert_eq!(controller.inherited_access(&folder).unwrap().allow_all, Some(true));
        assert_eq!(controller.access_settings(&folder).unwrap().allow_all, None);

        controller
            .update_settings(&folder, |settings| {
                settings.access.allow_all = Some(false);
                Ok(())
            })
            .unwrap();
        assert!(!controller.allows_profile_operation(chat, "threads.delete"));
        assert_eq!(
            controller.inherited_access(&SettingsScope::Agent(chat)).unwrap().allow_all,
            Some(false)
        );

        // Global rules saved without the switch are not overridden by it.
        controller
            .update_settings(&SettingsScope::Global, |settings| {
                settings
                    .access
                    .rules
                    .insert("threads.delete".into(), PermissionRule::Block);
                Ok(())
            })
            .unwrap();
        let global = controller.access_settings(&SettingsScope::Global).unwrap();
        assert_eq!(global.allow_all, Some(false));
        controller.shutdown();
    }

    #[test]
    fn folder_switches_override_global_and_each_agent_can_override_independently() {
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&scratch).unwrap();
        let directory = tempfile::tempdir_in(scratch).unwrap();
        let project_path = directory.path().join("project");
        std::fs::create_dir(&project_path).unwrap();
        let profile = crate::api::Profile::new(directory.path().join("profile"));
        let launch: crate::app::LaunchProvider =
            Arc::new(|_| Err(crate::agents::LaunchError::MissingCommand));
        let mut controller = Controller::load(Some(profile.store()), launch.clone());
        let one = controller.create_thread(AgentId::Codex, &project_path);
        let two = controller.create_thread(AgentId::Codex, &project_path);
        let connection = controller
            .save_mcp_connection(
                None,
                ConnectionInput {
                    name: "Repository reference".into(),
                    short_description: "Browse the reference".into(),
                    config: ConnectionConfig::parse(r#"{"command":"cat"}"#).unwrap(),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        controller
            .skill_add("review-project", "Review changes", "# Review", false)
            .unwrap();
        let folder = SettingsScope::Folder(project_path);
        let agent = SettingsScope::Agent(one);
        controller
            .update_settings(&folder, |settings| {
                settings.mcp_enabled.insert(connection.id.clone(), true);
                settings.skill_enabled.insert("review-project".into(), true);
                settings.access.allow_all = Some(true);
                Ok(())
            })
            .unwrap();
        controller
            .update_settings(&agent, |settings| {
                settings.mcp_enabled.insert(connection.id.clone(), false);
                settings
                    .skill_enabled
                    .insert("review-project".into(), false);
                settings
                    .access
                    .rules
                    .insert("threads.delete".into(), PermissionRule::Block);
                Ok(())
            })
            .unwrap();
        controller.shutdown();

        let mut reopened = Controller::load(Some(profile.store()), launch);
        let registry = reopened.mcp_connections().unwrap();
        assert!(
            !reopened.mcp_for_scope(&agent, &registry)[0]
                .input
                .enabled_for_all
        );
        assert!(
            reopened.mcp_for_scope(&SettingsScope::Agent(two), &registry)[0]
                .input
                .enabled_for_all
        );
        assert!(reopened.skills_for_scope(&agent).agent_hint().is_none());
        assert!(
            reopened
                .skills_for_scope(&SettingsScope::Agent(two))
                .agent_hint()
                .unwrap()
                .contains("review-project")
        );
        assert_eq!(
            reopened.inherited_access_rule(one, "threads.delete"),
            PermissionRule::Block
        );
        assert_eq!(
            reopened.inherited_access_rule(two, "threads.delete"),
            PermissionRule::Allow
        );
        reopened.shutdown();
    }
}
