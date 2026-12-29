//! Attributed main pushes use the same persistent, idle-chat delivery as issues.

use super::*;
use crate::main_push::{self, Receipt};
use crate::store::{MainSubscription, PermissionRule};

const REMEMBER_PUSHES: usize = 64;

impl Controller {
    pub(crate) fn set_main_subscription(&mut self, chat: ThreadId, subscribe: bool) -> Result<(), String> {
        let next = if subscribe {
            let project = self.project_of(chat).ok_or("The chat is unavailable.")?;
            let (_, repository) = crate::aliases::repository(&project).ok_or("The project is outside a Git working tree.")?;
            if self.main_subscriptions.get(&chat).is_some_and(|entry| entry.project == project && entry.repository == repository) {
                return Ok(());
            }
            Some(MainSubscription { project, repository, recent: Vec::new(), pending: Vec::new() })
        } else {
            None
        };
        let previous = self.main_subscriptions.remove(&chat);
        if let Some(next) = next {
            self.main_subscriptions.insert(chat, next);
        } else if previous.is_none() {
            return Ok(());
        }
        if let Err(error) = self.persist_now() {
            self.main_subscriptions.remove(&chat);
            self.main_subscriptions.extend(previous.map(|entry| (chat, entry)));
            return Err(error);
        }
        self.touch();
        Ok(())
    }

    pub(crate) fn record_main_push(
        &mut self,
        workspace: &Path,
        receipt: &Receipt,
        author: Option<ThreadId>,
    ) -> Result<(), String> {
        let (_, repository) = crate::aliases::repository(workspace).ok_or("The Git working tree is unavailable.")?;
        if !self.main_subscriptions.iter().any(|(chat, entry)| Some(*chat) != author && entry.repository == repository) {
            return Ok(());
        }
        let (after, commits) = main_push::commits(workspace, receipt)?;
        let pusher = author.map_or_else(|| "The user".into(), |chat| format!("Chat #{}", chat.get()));
        let line = format!("- {pusher} pushed to origin/main.\n{}", commits.join("\n"));
        let mut changed = false;
        for (chat, entry) in &mut self.main_subscriptions {
            if Some(*chat) == author || entry.repository != repository || entry.recent.contains(&after) {
                continue;
            }
            entry.pending.push(line.clone());
            entry.recent.push(after.clone());
            if entry.recent.len() > REMEMBER_PUSHES {
                entry.recent.remove(0);
            }
            changed = true;
        }
        if changed {
            self.touch();
            self.persist_now()?;
        }
        Ok(())
    }

    pub(super) fn deliver_main_updates(&mut self) -> bool {
        if self.main_subscriptions.is_empty() {
            return false;
        }
        let mut saved = std::mem::take(&mut self.main_subscriptions);
        let original = saved.len();
        let mut ready = Vec::new();
        saved.retain(|chat, entry| {
            if self.thread(*chat).is_none() {
                return false;
            }
            if entry.pending.is_empty() || !self.can_deliver_peer_update(*chat) {
                return true;
            }
            if self.project_of(*chat).as_deref() != Some(&entry.project)
                || self.inherited_access_rule(*chat, "main.subscribe") == PermissionRule::Block
                || crate::aliases::repository(&entry.project).is_none_or(|(_, repository)| repository != entry.repository)
            {
                return false;
            }
            let lines = std::mem::take(&mut entry.pending).join("\n");
            ready.push((*chat, format!("[Akerflux] Project main changed:\n{lines}")));
            true
        });
        let changed = saved.len() != original || !ready.is_empty();
        self.main_subscriptions = saved;
        for (chat, text) in ready {
            self.deliver_peer_update(chat, text);
        }
        changed
    }
}
