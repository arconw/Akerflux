//! The Git worktrees of the subagents of a project.

use super::*;
use crate::desktop_sync::Command;
use crate::store::ProjectSettings;
use crate::worktrees::{Candidate, ChatWorktree, Removal, Worktree, Worktrees};

const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// A deleted chat needs a moment until its programs are gone.
const RETRY_AFTER: Duration = Duration::from_secs(3);
const RETRIES: u32 = 20;

#[derive(Default)]
pub(super) struct SharedWorktrees {
    list: Option<Worktrees>,
    next_check: Option<Instant>,
    checking: Option<thread::JoinHandle<bool>>,
    retries: u32,
}

/// Tells a new subagent about its worktree.
pub(super) fn introduction(thread: &Thread) -> Option<String> {
    thread.worktree.as_ref().map(|worktree| {
        format!(
            "Your folder is a Git worktree of its own on the branch `{}`. Commit your work there.",
            worktree.name
        )
    })
}

impl Controller {
    pub(super) fn open_worktrees(&mut self, root: &Path) {
        match Worktrees::open(root) {
            Ok(worktrees) => self.worktrees.list = Some(worktrees),
            Err(error) => eprintln!("[worktrees] {error}"),
        }
        self.worktrees.next_check = Some(Instant::now());
    }

    /// The worktrees of a project, also in a window.
    pub fn worktree_rows(&self, project: &Path) -> Result<Vec<Worktree>, String> {
        if let Some(remote) = self.remote.as_ref() {
            let rows = remote.worktrees.rows.iter().filter(|(known, _, _)| known == project);
            return Ok(rows.map(|(_, row, live)| row.clone().with_live(live.clone())).collect());
        }
        Ok(self.worktrees()?.in_project(project))
    }

    /// The last search for old build folders of a project, also in a window.
    pub fn worktree_cleaning(&self, project: &Path) -> Result<crate::worktrees::Cleaning, String> {
        if let Some(remote) = self.remote.as_ref() {
            let found = remote.worktrees.cleaning.iter().find(|(known, _)| known == project);
            return Ok(found.map(|(_, cleaning)| cleaning.clone()).unwrap_or_default());
        }
        Ok(self.worktrees()?.cleaning(project))
    }

    /// Looks for build folders older than `days`, and removes them if `remove`.
    pub fn clean_worktrees(&mut self, project: &Path, days: u64, remove: bool) -> Result<(), String> {
        if self.is_remote() {
            let command = Command::CleanWorktrees { project: project.to_owned(), days, remove };
            return self.fwd::<serde_json::Value>(command).map(drop);
        }
        self.worktrees()?.clean(project, days, remove);
        Ok(())
    }

    pub fn worktrees(&self) -> Result<&Worktrees, String> {
        self.worktrees.list.as_ref().ok_or_else(|| "The worktree list is not available.".into())
    }

    /// The worktrees of a project, with the title of each chat that exists.
    #[must_use]
    pub fn project_worktrees(&self, project: &Path) -> Vec<(Worktree, Option<&Thread>)> {
        let rows = self.worktree_rows(project);
        let rows = rows.unwrap_or_default().into_iter();
        rows.map(|row| {
            let chat = self.worktree_chat(project, &row);
            (row, chat)
        })
        .collect()
    }

    fn worktree_chat(&self, project: &Path, row: &Worktree) -> Option<&Thread> {
        self.chat.thread(row.chat).filter(|chat| {
            chat.worktree
                .as_ref()
                .is_some_and(|own| own.name == row.name && own.project == project)
        })
    }

    pub(super) fn place_child(
        &self,
        parent: &Thread,
        child: ThreadId,
        place: &ChildPlace,
    ) -> Result<Option<ChatWorktree>, String> {
        let project = ProjectSettings::workspace_key(&parent.workspace);
        let Some(name) = &place.worktree else { return Ok(None) };
        if self.project_contents(&project).main_writable.is_none() {
            return Err("Ask the user once for this project: may agents in worktrees write to the main checkout? Save the answer with `af worktree protect on` (they may not) or `af worktree protect off`.".into());
        }
        let exists = |id| self.chat.thread(id).is_some();
        self.worktrees()?.reserve(&project, parent.folder(), name, child, exists).map(Some)
    }

    /// Checks all worktrees soon, and removes those that nobody needs.
    pub fn check_worktrees(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(Command::CheckWorktrees);
        }
        self.worktrees.next_check = Some(Instant::now());
        self.worktrees.retries = RETRIES;
    }

    #[must_use]
    pub fn checking_worktrees(&self) -> bool {
        if let Some(remote) = self.remote.as_ref() {
            return remote.worktrees.checking;
        }
        self.worktrees.checking.is_some()
            || self.worktrees.next_check.is_some_and(|next| next <= Instant::now())
    }

    fn candidate(&self, project: PathBuf, row: &Worktree) -> Candidate {
        let chat_exists = self.worktree_chat(&project, row).is_some();
        Candidate { project, name: row.name.clone(), chat: row.chat, chat_exists }
    }

    pub(super) fn poll_worktrees(&mut self) {
        if self.worktrees.checking.as_ref().is_some_and(thread::JoinHandle::is_finished)
            && let Some(done) = self.worktrees.checking.take()
            && done.join().unwrap_or(false)
            && self.worktrees.retries > 0
        {
            self.worktrees.retries -= 1;
            self.worktrees.next_check = Some(Instant::now() + RETRY_AFTER);
        }
        let due = self.worktrees.next_check.is_some_and(|next| next <= Instant::now());
        // Without the chats every worktree would look abandoned.
        if !due || self.worktrees.checking.is_some() || self.startup_error.is_some() {
            return;
        }
        let Some(worktrees) = self.worktrees.list.clone() else { return };
        self.worktrees.next_check = Some(Instant::now() + CHECK_EVERY);
        let candidates = worktrees
            .all()
            .into_iter()
            .map(|(project, row)| self.candidate(project, &row))
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return;
        }
        self.worktrees.checking = Some(thread::spawn(move || {
            let results = candidates.iter().map(|candidate| worktrees.check(candidate));
            results.filter(|result| *result == Removal::InUse).count() > 0
        }));
    }

    /// Starts to remove one worktree. `accepted` is the [`Worktree::risk`] that
    /// the user agreed to lose. The outcome shows in the list.
    pub fn remove_worktree(
        &mut self,
        project: &Path,
        name: &str,
        accepted: Option<String>,
    ) -> Result<(), String> {
        if self.is_remote() {
            let command = Command::RemoveWorktree { project: project.to_owned(), name: name.to_owned(), accepted };
            return self.fwd::<serde_json::Value>(command).map(drop);
        }
        let worktrees = self.worktrees()?.clone();
        let rows = worktrees.in_project(project);
        let row = rows
            .iter()
            .find(|row| row.name == name)
            .ok_or_else(|| format!("There is no worktree `{name}`."))?;
        let candidate = self.candidate(project.to_owned(), row);
        if let Some(chat) = self.worktree_chat(project, row) {
            if chat.status != ThreadStatus::Idle || chat.active_turn().is_some() {
                return Err(format!("Chat #{} is running. Stop it first.", chat.id.get()));
            }
            // Its idle adapter has the folder open.
            if let Some(segment) = chat.active_segment {
                self.stop_worker(segment);
            }
        }
        worktrees.start_request(project, name);
        thread::spawn(move || {
            let mut tries = 0;
            let result = loop {
                match worktrees.remove(&candidate, accepted.as_deref()) {
                    Ok(Removal::InUse) if tries < 5 => {
                        tries += 1;
                        thread::sleep(Duration::from_millis(600));
                    }
                    Ok(Removal::InUse) => break Some("A program still runs in it.".into()),
                    Ok(Removal::Done) => break None,
                    Err(error) => break Some(error),
                }
            };
            worktrees.finish_request(&candidate.project, &candidate.name, result);
        });
        Ok(())
    }
}
