//! Connects the issues of a project to its chats.

use super::*;
use crate::issues::{Author, Change, Executor, Issue, IssueStore};
use crate::store::ProjectSettings;

impl Controller {
    pub(super) fn open_issues(&mut self, root: &Path) {
        match IssueStore::open(root) {
            Ok(store) => self.issues = store,
            Err(error) => eprintln!("[issues] {error}"),
        }
    }

    #[must_use]
    pub fn issues(&self) -> &IssueStore {
        &self.issues
    }

    /// Changes issues or their settings, and lets the window follow.
    pub fn change_issues<T>(
        &mut self,
        change: impl FnOnce(&mut IssueStore) -> Result<T, String>,
    ) -> Result<T, String> {
        let result = change(&mut self.issues);
        self.issues_revision = self.issues_revision.wrapping_add(1);
        self.touch();
        result
    }

    #[must_use]
    pub(crate) fn issues_revision(&self) -> u64 {
        self.issues_revision
    }

    /// The project of a chat, also when the chat works in a worktree.
    #[must_use]
    pub fn project_of(&self, id: ThreadId) -> Option<PathBuf> {
        self.thread(id).map(|thread| ProjectSettings::workspace_key(&thread.workspace))
    }

    #[must_use]
    pub(crate) fn issue_author(&self, id: ThreadId) -> Option<Author> {
        self.thread(id).map(|thread| Author { chat: id, title: thread.title.clone() })
    }

    /// Whether every executor is a role or group of the project. `known` were
    /// there before, and may be gone meanwhile.
    pub(crate) fn check_executors(
        &self,
        project: &Path,
        list: &[Executor],
        known: &[Executor],
    ) -> Result<(), String> {
        let contents = self.project_contents(project);
        let missing = list.iter().find(|entry| {
            contents.members(&entry.name).is_none()
                && !known.iter().any(|known| known.name == entry.name)
        });
        missing.map_or(Ok(()), |entry| {
            Err(match entry.name.as_str() {
                "" => "Choose a role or group for each executor.".into(),
                name => format!("There is no role or group `{name}`."),
            })
        })
    }

    /// The first issue of an agent turns the issues of a project on.
    pub(crate) fn create_issue(
        &mut self,
        project: &Path,
        change: &Change,
    ) -> Result<Issue, String> {
        self.change_issues(|store| {
            match store.settings(project).enabled {
                Some(true) => {}
                Some(false) => {
                    return Err("Issues are turned off in this project. Ask the user first, then `af issue on` turns them on.".into());
                }
                None => store.configure(project, Some(true), None, false)?,
            }
            store.create(project, change)
        })
    }
}
