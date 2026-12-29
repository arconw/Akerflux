//! What a project gives its subagents: roles, notes, docs and skills.

use super::*;
use crate::project_storage::{Contents, Group, ProjectStorage, Role};
use crate::store::ProjectSettings;

/// What an executor of an issue can be.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Setup {
    Role(Role),
    Group(Group),
}

/// What a new subagent gets besides its connector.
#[derive(Default)]
pub(crate) struct ChildPlace {
    pub(crate) role: Option<String>,
    pub(crate) worktree: Option<String>,
}

impl Controller {
    pub(super) fn open_storage(&mut self, root: &Path) {
        match ProjectStorage::open(root) {
            Ok(storage) => self.storage = storage,
            Err(error) => eprintln!("[storage] {error}"),
        }
        self.open_worktrees(root);
        self.open_issues(root);
    }

    /// The roles, notes and skills that a project has now.
    #[must_use]
    pub fn project_contents(&self, project: &Path) -> Contents {
        self.storage.read(&ProjectSettings::workspace_key(project))
    }

    pub fn project_storage(&mut self) -> &mut ProjectStorage {
        &mut self.storage
    }

    /// Saves a role or group that the user edited. If it had another name
    /// before, groups, categories and issues follow.
    pub(crate) fn save_setup(
        &mut self,
        project: &Path,
        setup: &Setup,
        old: &str,
    ) -> Result<(), String> {
        if self.is_remote() {
            // A server from before model lists cannot read a role, and would
            // drop the models of a group.
            if matches!(setup, Setup::Role(_)) || matches!(setup, Setup::Group(group) if !group.setups.is_empty()) {
                self.server_has_models()?;
            }
            let command = crate::desktop_sync::Command::SaveSetup {
                project: project.to_owned(),
                setup: setup.clone(),
                old: old.to_owned(),
            };
            let saved = self.fwd::<serde_json::Value>(command).map(drop);
            self.storage.forget_reads();
            return saved;
        }
        let name = match setup {
            Setup::Role(role) => &role.name,
            Setup::Group(group) => &group.name,
        };
        let renamed = name != old;
        if renamed && self.project_contents(project).members(name).is_some() {
            return Err(format!("There already is a role or group `{name}`."));
        }
        match setup {
            Setup::Role(role) => self.storage.set_role(project, role)?,
            Setup::Group(group) => self.storage.set_group(project, group)?,
        }
        self.storage.mark_by_user(project, name, true)?;
        if renamed && !old.is_empty() {
            self.storage.rename_in_groups(project, old, name)?;
            self.change_issues(|store| store.rename_executor(project, old, name))?;
            match setup {
                Setup::Role(_) => self.storage.remove_role(project, old)?,
                Setup::Group(_) => self.storage.remove_group(project, old)?,
            }
            self.storage.mark_by_user(project, old, false)?;
        }
        Ok(())
    }

    /// Where a role or group is used, for example “pair and 3 issues”.
    pub(crate) fn setup_uses(&self, project: &Path, name: &str) -> Result<Option<String>, String> {
        if let Some(calls) = self.server_calls() {
            let call = crate::desktop_sync::Call::SetupUses { project: project.to_owned(), name: name.to_owned() };
            return crate::desktop_sync::call_as(&*calls, call);
        }
        let groups = self.project_contents(project).groups;
        let groups = groups.into_iter().filter(|group| group.roles.iter().any(|role| role == name));
        let mut uses = groups.map(|group| group.name).collect::<Vec<_>>();
        let (categories, issues) = self.issues.uses(project, name)?;
        uses.extend(categories.into_iter().map(|category| format!("the category {category}")));
        match issues {
            0 => {}
            1 => uses.push("1 issue".into()),
            count => uses.push(format!("{count} issues")),
        }
        let last = uses.pop();
        Ok(last.map(|last| match uses.is_empty() {
            true => last,
            false => format!("{} and {last}", uses.join(", ")),
        }))
    }

    pub(crate) fn remove_setup(&mut self, project: &Path, name: &str) -> Result<(), String> {
        if self.is_remote() {
            let command = crate::desktop_sync::Command::RemoveSetup { project: project.to_owned(), name: name.to_owned() };
            let removed = self.fwd::<serde_json::Value>(command).map(drop);
            self.storage.forget_reads();
            return removed;
        }
        if self.project_contents(project).group(name).is_some() {
            self.storage.remove_group(project, name)?;
        } else {
            self.storage.remove_role(project, name)?;
        }
        self.storage.mark_by_user(project, name, false)
    }

    /// The approved skills from the `.akerflux` folder of a scope's project.
    pub(crate) fn shared_skills(&self, scope: &SettingsScope) -> Vec<crate::skills::Skill> {
        let folder = match scope {
            SettingsScope::Global => None,
            SettingsScope::Folder(path) => Some(path),
            SettingsScope::Agent(id) => self.thread(*id).map(|thread| &thread.workspace),
        };
        folder.map(|path| self.project_contents(path).skills).unwrap_or_default()
    }

    pub(super) fn check_role(&self, parent: &Thread, place: &ChildPlace) -> Result<(), String> {
        match &place.role {
            Some(role) if self.project_contents(&parent.workspace).role(role).is_none() => {
                Err(format!("There is no role `{role}`."))
            }
            _ => Ok(()),
        }
    }

    /// What a new session of a subagent hears first.
    pub(super) fn introduction(&self, thread: &Thread) -> Option<String> {
        thread.subagent.as_ref()?;
        let contents = self.project_contents(&thread.workspace);
        let protected = thread.worktree.as_ref().filter(|worktree|
            self.project_contents(&worktree.project).main_checkout_read_only());
        let parts = contents
            .introduction(thread.role.as_deref())
            .into_iter()
            .chain(worktrees::introduction(thread))
            .chain(protected.map(|worktree| {
                format!("The main checkout in {} is read-only for you.", worktree.project.display())
            }))
            .collect::<Vec<_>>();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}
