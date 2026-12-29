//! Connects project issue changes to subscribed chats and the chats assigned to issues.

use super::*;
use crate::domain::REPLY_QUOTE;
use crate::issues::{Author, Board, Cache, Change, Details, Entry, Executor, Issue, IssueStore};
use crate::store::{IssueNotification, IssueSubscription, PermissionRule, ProjectSettings};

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
        self.change_issue(project, id, change, None)
    }

    pub(crate) fn change_issue(
        &mut self,
        project: &Path,
        id: u64,
        change: &Change,
        author: Option<&Author>,
    ) -> Result<Issue, String> {
        let before = self.issue_before_update(project, id, author.is_none())?;
        let issue = self.change_issues(|store| store.change(project, id, change, author))?;
        let Some(before) = before else { return Ok(issue) };
        let mut summary = Vec::new();
        let mut details = String::new();
        let moved = issue.status != before.issue.status;
        let description_changed = change.text.as_ref().is_some_and(|text| *text != before.text);
        if moved {
            let mut movement = format!("moved from {} to {}", before.issue.status, issue.status);
            if description_changed {
                movement.push_str(", with a new description");
            }
            summary.push(movement);
            if let Ok(board) = self.issues.board(project)
                && let Some(status) = board.statuses.iter().find(|status| status.name == issue.status)
                && !status.rule.is_empty()
            {
                details = format!("\n  Rule of {}: {}", status.name, status.rule);
            }
        } else if description_changed {
            summary.push("changed the description".into());
        }
        if issue.title != before.issue.title {
            summary.push(format!("renamed from \"{}\"", before.issue.title));
        }
        if issue.category != before.issue.category {
            let category = match &issue.category {
                Some(category) => format!("moved to category {category}"),
                None => "removed from its category".into(),
            };
            summary.push(category);
        }
        if issue.executors != before.issue.executors {
            summary.push("changed executors".into());
        }
        if let Some(work) = &change.work {
            summary.push(format!("assigned to chat #{}", work.chat.get()));
        }
        if !change.pictures.is_empty() {
            summary.push("added attachments".into());
        }
        if !summary.is_empty() {
            let worker = if moved && author.is_none() {
                self.issue_recipient(project, &before, change.work.as_ref())
            } else {
                None
            };
            self.record_issue_news(
                project,
                &issue,
                &summary.join(", "),
                details,
                author.map(|author| author.chat),
                worker,
            );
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
        self.reply_to_issue(project, id, entry, ask, files)
    }

    pub(crate) fn reply_to_issue(
        &mut self,
        project: &Path,
        id: u64,
        entry: Entry,
        ask: bool,
        files: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        let author = entry.author.as_ref().map(|author| author.chat);
        let before = self.issue_before_update(project, id, author.is_none())?;
        let worker = before.as_ref()
            .filter(|_| author.is_none())
            .and_then(|before| self.issue_recipient(project, before, entry.work.as_ref()));
        let mut details = String::new();
        let text = entry.text.trim();
        for line in text.chars().take(MAX_REPLY).collect::<String>().lines() {
            details.push('\n');
            details.push_str(format!("{REPLY_QUOTE}{line}").trim_end());
        }
        if text.chars().count() > MAX_REPLY {
            details.push_str("\n  The reply goes on, read the issue.");
        }
        self.change_issues(|store| store.reply_with_files(project, id, entry, ask, files))?;
        if let Some(before) = before {
            self.record_issue_news(project, &before.issue, "replied", details, author, worker);
        }
        Ok(())
    }

    fn issue_recipient(&self, project: &Path, issue: &Details, work: Option<&Author>) -> Option<ThreadId> {
        work.map(|work| work.chat).or_else(|| self.issue_worker(project, issue))
    }

    fn has_issue_subscribers(&self, project: &Path) -> bool {
        self.issue_subscriptions.values().any(|subscription| subscription.project == project)
    }

    fn issue_before_update(&self, project: &Path, id: u64, for_worker: bool) -> Result<Option<Details>, String> {
        if for_worker {
            return self.issues.read(project, id).map(Some);
        }
        Ok(self.has_issue_subscribers(project)
            .then(|| self.issues.read_head(project, id).ok())
            .flatten())
    }

    pub(crate) fn set_issue_subscription(
        &mut self,
        chat: ThreadId,
        project: &Path,
        subscribe: bool,
    ) -> Result<(), String> {
        let current = self.issue_subscriptions.get(&chat);
        if (subscribe && current.is_some_and(|current| current.project == project))
            || (!subscribe && current.is_none())
        {
            return Ok(());
        }
        let previous = self.issue_subscriptions.remove(&chat);
        if subscribe {
            self.issue_subscriptions.insert(chat, IssueSubscription {
                project: project.to_owned(),
                pending: Vec::new(),
            });
        }
        if let Err(error) = self.persist_now() {
            self.issue_subscriptions.remove(&chat);
            self.issue_subscriptions.extend(previous.map(|previous| (chat, previous)));
            return Err(error);
        }
        if let Some(previous) = previous.filter(|previous| previous.project == project) {
            self.issue_news.extend(previous.pending.into_iter().filter(|news| news.directed)
                .map(|news| (chat, format!("{}{}", news.line, news.details))));
        }
        self.touch();
        Ok(())
    }

    fn record_issue_news(
        &mut self,
        project: &Path,
        issue: &Issue,
        summary: &str,
        details: String,
        author: Option<ThreadId>,
        worker: Option<ThreadId>,
    ) {
        let Issue { id, title, .. } = issue;
        let line = format!("- Issue {id} \"{title}\": {summary}");
        let mut directed = worker;
        for (chat, subscription) in &mut self.issue_subscriptions {
            if Some(*chat) != author && subscription.project == project {
                let directs_here = directed == Some(*chat);
                subscription.pending.push(IssueNotification {
                    line: line.clone(),
                    details: details.clone(),
                    author,
                    directed: directs_here,
                });
                if directs_here {
                    directed = None;
                }
            }
        }
        if let Some(chat) = directed {
            self.issue_news.push((chat, format!("{line}{details}")));
        }
        if let Some(chat) = worker
            && let Some(thread) = self.chat.thread_mut(chat)
            && thread.status == ThreadStatus::Idle
            && thread.queue.iter().all(|queued| queued.host)
        {
            // A new directed user update resumes a stopped chat, like a typed message.
            thread.dispatch_paused = false;
            self.resume_host_notifications(chat);
        }
    }

    pub(super) fn drop_subscriptions_outside_project(&mut self, chat: ThreadId) {
        let project = self.project_of(chat);
        self.limit_subscriptions.drop_outside(chat, project.as_deref());
        if self.main_subscriptions.get(&chat).is_some_and(|entry| Some(&entry.project) != project.as_ref()) {
            self.main_subscriptions.remove(&chat);
        }
        if self.issue_subscriptions.get(&chat).is_some_and(|subscription| {
            project.as_deref() != Some(&subscription.project)
        }) {
            self.issue_subscriptions.remove(&chat);
        }
    }

    pub(super) fn deliver_issue_news(&mut self) -> bool {
        const FOOTER: &str = "`af issue read NUMBER` shows all of it. If you already handled this, continue without repeating work.";
        let mut news = std::mem::take(&mut self.issue_news);
        let mut ready = self.take_ready(&mut news);
        self.issue_news = news;
        let mut subscriptions = std::mem::take(&mut self.issue_subscriptions);
        let mut subscription_updates = Vec::new();
        let mut changed = false;
        subscriptions.retain(|chat, subscription| {
            if self.chat.thread(*chat).is_none() {
                changed = true;
                return false;
            }
            if subscription.pending.is_empty() || !self.can_deliver_peer_update(*chat) {
                return true;
            }
            if self.project_of(*chat).as_deref() != Some(&subscription.project) {
                changed = true;
                return false;
            }
            if ["issues.read", "issues.subscribe"].into_iter()
                .any(|action| self.inherited_access_rule(*chat, action) == PermissionRule::Block)
            {
                ready.entry(*chat).or_default().extend(subscription.pending.iter()
                    .filter(|news| news.directed)
                    .map(|news| format!("{}{}", news.line, news.details)));
                changed = true;
                return false;
            }
            let lines = ready.remove(chat).unwrap_or_default().into_iter().chain(
                std::mem::take(&mut subscription.pending).into_iter().map(|news| {
                    let author = news.author.map_or_else(|| "user".into(), |chat| format!("chat #{}", chat.get()));
                    format!("{} ({author}){}", news.line, news.details)
                }),
            ).collect::<Vec<_>>().join("\n");
            let text = format!("[Akerflux] Project issues changed:\n{lines}\n{FOOTER}");
            subscription_updates.push((*chat, text));
            true
        });
        self.issue_subscriptions = subscriptions;
        for (chat, text) in subscription_updates {
            self.deliver_peer_update(chat, text);
            changed = true;
        }
        for (chat, lines) in ready.into_iter().filter(|(_, lines)| !lines.is_empty()) {
            let lines = lines.join("\n");
            let text = format!("[Akerflux] The user changed an issue:\n{lines}\n{FOOTER}");
            self.deliver_peer_update(chat, text);
            changed = true;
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
        let issue = self.change_issues(|store| {
            match store.settings(project).enabled {
                Some(true) => {}
                Some(false) => {
                    return Err("Issues are turned off in this project. Use `af issue on` to turn them on.".into());
                }
                None => store.configure(project, Some(true), None, false)?,
            }
            store.create_by(project, change, creator)
        })?;
        self.record_issue_news(project, &issue, "created", String::new(), creator, None);
        Ok(issue)
    }

    pub(crate) fn create_issue_for_user(&mut self, project: &Path, change: &Change) -> Result<Issue, String> {
        let issue = self.change_issues(|store| store.create(project, change))?;
        if !self.is_remote() {
            self.record_issue_news(project, &issue, "created", String::new(), None, None);
        }
        Ok(issue)
    }

    pub(crate) fn remove_issue_for_user(&mut self, project: &Path, id: u64) -> Result<(), String> {
        let before = self.issue_before_update(project, id, false)?;
        self.change_issues(|store| store.remove(project, id))?;
        if let Some(before) = before {
            self.record_issue_news(project, &before.issue, "deleted", String::new(), None, None);
        }
        Ok(())
    }

    pub(crate) fn set_issue_board(
        &mut self,
        project: &Path,
        board: Board,
        by_user: bool,
        author: Option<ThreadId>,
    ) -> Result<(), String> {
        let before = self.has_issue_subscribers(project)
            .then(|| self.issues.list(project, &mut Cache::new()).ok()).flatten();
        self.change_issues(|store| store.set_board(project, board, by_user))?;
        if let Some(before) = before
            && let Ok(after) = self.issues.list(project, &mut Cache::new())
        {
            let statuses = before.issues.iter().map(|issue| (issue.id, issue.status.as_str()))
                .collect::<BTreeMap<_, _>>();
            for issue in &after.issues {
                if let Some(old) = statuses.get(&issue.id).copied().filter(|old| *old != issue.status.as_str()) {
                    let summary = format!("status renamed from {old} to {}", issue.status);
                    self.record_issue_news(project, issue, &summary, String::new(), author, None);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn correct_issue(
        &mut self,
        project: &Path,
        id: u64,
        creator: ThreadId,
        title: Option<&str>,
    ) -> Result<bool, String> {
        let before = self.issue_before_update(project, id, false)?;
        let corrected = self.change_issues(|store| store.correct_draft(project, id, creator, title))?;
        if corrected && let Some(mut before) = before {
            let summary = match title.map(str::trim) {
                Some(title) if title == before.issue.title => return Ok(true),
                Some(title) => {
                    let old = std::mem::replace(&mut before.issue.title, title.to_owned());
                    format!("renamed from \"{old}\"")
                }
                None => "deleted".into(),
            };
            self.record_issue_news(project, &before.issue, &summary, String::new(), Some(creator), None);
        }
        Ok(corrected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_waits_for_a_busy_chat_and_keeps_changes_in_order() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        controller.open_issues(&project);
        let chat = controller.create_thread(AgentId::OpenCode, &project);
        controller.set_issue_subscription(chat, &project, true).unwrap();
        controller.test_mark_running(chat);
        let create = |controller: &mut Controller, title: &str| {
            let change = Change { title: Some(title.into()), ..Default::default() };
            controller.create_issue(&project, &change, None).unwrap();
        };
        create(&mut controller, "First");
        assert!(!controller.deliver_issue_news());
        create(&mut controller, "Second");
        assert!(!controller.deliver_issue_news());
        controller.test_finish_running(chat);
        assert!(controller.deliver_issue_news());
        let message = controller.thread(chat).unwrap().messages.last().unwrap();
        assert!(message.host);
        assert!(message.text.contains("- Issue 1 \"First\": created (user)\n- Issue 2 \"Second\": created (user)\n"));
        assert!(!controller.deliver_issue_news());
    }
}
