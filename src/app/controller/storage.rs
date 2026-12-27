//! What a project gives its subagents: roles, notes, docs and skills.

use super::*;
use crate::project_storage::{Contents, ProjectStorage};
use crate::store::ProjectSettings;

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
        let protected = thread.worktree.is_some() && contents.main_writable == Some(false);
        let parts = contents
            .introduction(thread.role.as_deref())
            .into_iter()
            .chain(worktrees::introduction(thread))
            .chain(protected.then(|| {
                format!("The main checkout in {} is read-only for you.", thread.workspace.display())
            }))
            .collect::<Vec<_>>();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}
