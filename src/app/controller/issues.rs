//! Connects the issues of a project to its chats, and wakes a chat when the
//! user changes the issue that it works on.

use super::*;
use crate::domain::REPLY_QUOTE;
use crate::issues::{Author, Change, Details, Entry, Executor, Issue, IssueStore};
use crate::store::ProjectSettings;

const MAX_REPLY: usize = 2000;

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

    /// The chat that hears what the user does to an issue: the one that asked,
    /// else the one that the issue was given to last, else the last that wrote.
    #[must_use]
    pub(crate) fn issue_worker(&self, project: &Path, details: &Details) -> Option<ThreadId> {
        let here = |author: &&Author| {
            self.project_of(author.chat).is_some_and(|found| found == project)
        };
        let entries = || details.entries.iter().rev();
        let asked = entries().find(|entry| {
            details.issue.waiting && !entry.text.is_empty() && entry.ask != Some(false)
        });
        let asked = asked.and_then(|entry| entry.author.as_ref()).filter(here);
        asked
            .or_else(|| entries().filter_map(|entry| entry.work.as_ref()).find(here))
            .or_else(|| entries().filter_map(|entry| entry.author.as_ref()).find(here))
            .map(|author| author.chat)
    }

    /// Changes an issue for the user. A new status wakes the chat that works
    /// on the issue.
    pub fn change_issue_for_user(
        &mut self,
        project: &Path,
        id: u64,
        change: &Change,
    ) -> Result<Issue, String> {
        if self.is_remote() {
            let command = crate::desktop_sync::Command::ChangeIssueForUser {
                project: project.to_owned(),
                id,
                change: change.clone(),
            };
            return self.fwd(command);
        }
        let before = self.issues.read(project, id)?;
        let board = self.issues.board(project)?;
        let issue = self.change_issues(|store| store.change(project, id, change, None))?;
        if issue.status != before.issue.status {
            let mut news = format!("moved from {} to {}", before.issue.status, issue.status);
            if change.text.as_ref().is_some_and(|text| *text != before.text) {
                news.push_str(", with a new description");
            }
            let status = board.statuses.iter().find(|status| status.name == issue.status);
            if let Some(status) = status.filter(|status| !status.rule.is_empty()) {
                news.push_str(&format!("\n  Rule of {}: {}", status.name, status.rule));
            }
            self.tell_worker(project, &before, change.work.as_ref(), &news);
        }
        Ok(issue)
    }

    /// Adds a reply of the user and wakes the chat that works on the issue.
    pub fn reply_for_user(
        &mut self,
        project: &Path,
        id: u64,
        entry: Entry,
        ask: bool,
    ) -> Result<(), String> {
        self.reply_for_user_with_files(project, id, entry, ask, &[])
    }

    pub(crate) fn reply_for_user_with_files(
        &mut self,
        project: &Path,
        id: u64,
        entry: Entry,
        ask: bool,
        files: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        if self.is_remote() {
            let command = crate::desktop_sync::Command::ReplyForUser {
                project: project.to_owned(),
                id,
                entry,
                ask,
                files: files.to_vec(),
            };
            return self.fwd::<serde_json::Value>(command).map(drop);
        }
        let before = self.issues.read(project, id)?;
        let mut news = String::from("replied");
        let text = entry.text.trim();
        for line in text.chars().take(MAX_REPLY).collect::<String>().lines() {
            news.push('\n');
            news.push_str(format!("{REPLY_QUOTE}{line}").trim_end());
        }
        if text.chars().count() > MAX_REPLY {
            news.push_str("\n  The reply goes on, read the issue.");
        }
        let work = entry.work.clone();
        self.change_issues(|store| store.reply_with_files(project, id, entry, ask, files))?;
        self.tell_worker(project, &before, work.as_ref(), &news);
        Ok(())
    }

    /// Keeps the news for `work`, the chat that the user named with the change,
    /// or for the one that works on the issue.
    fn tell_worker(&mut self, project: &Path, issue: &Details, work: Option<&Author>, news: &str) {
        let named = work.map(|work| work.chat);
        if let Some(chat) = named.or_else(|| self.issue_worker(project, issue)) {
            // Like a message of the user, this wakes a chat that they stopped
            // before. What they did before the stop does not. Updates that the
            // chat holds go first, messages of the user stay with them.
            if let Some(thread) = self.chat.thread_mut(chat)
                && thread.status == ThreadStatus::Idle
                && thread.queue.iter().all(|queued| queued.host)
            {
                thread.dispatch_paused = false;
                self.resume_host_notifications(chat);
            }
            let Issue { id, title, .. } = &issue.issue;
            self.issue_news.push((chat, format!("- Issue {id} \"{title}\": {news}")));
        }
    }

    /// Wakes the chats that the user has news for, once for all of them.
    pub(super) fn deliver_issue_news(&mut self) -> bool {
        const FOOTER: &str = "`af issue read NUMBER` shows all of it. If you already handled this, continue without repeating work.";
        if self.issue_news.is_empty() {
            return false;
        }
        let mut news = std::mem::take(&mut self.issue_news);
        let ready = self.take_ready(&mut news);
        self.issue_news = news;
        let changed = !ready.is_empty();
        for (chat, lines) in ready {
            let lines = lines.join("\n");
            let text = format!("[Akerflux] The user changed an issue:\n{lines}\n{FOOTER}");
            self.deliver_peer_update(chat, text);
        }
        changed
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
        creator: Option<ThreadId>,
    ) -> Result<Issue, String> {
        self.change_issues(|store| {
            match store.settings(project).enabled {
                Some(true) => {}
                Some(false) => {
                    return Err("Issues are turned off in this project. Ask the user first, then `af issue on` turns them on.".into());
                }
                None => store.configure(project, Some(true), None, false)?,
            }
            store.create_by(project, change, creator)
        })
    }
}
