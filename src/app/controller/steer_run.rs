//! Sends the user's waiting messages into the running turn, one after another.

use super::{Controller, SendRejection};
use crate::desktop_sync::{Command, STEER_QUEUE_PROTOCOL};
use crate::domain::{Attachment, QueueEntryId, ThreadId, TurnTicket};
use std::collections::BTreeSet;

/// The messages still to be steered. Each is requested after the previous one
/// was taken, so they arrive in queue order.
pub(super) struct SteerRun {
    ticket: TurnTicket,
    waiting: BTreeSet<QueueEntryId>,
}

impl Controller {
    /// Sends a user prompt and, when a turn is running that can take it, steers
    /// the user's queue into that turn with the new prompt last.
    pub(crate) fn send_and_steer(
        &mut self,
        id: ThreadId,
        text: String,
        attachments: Vec<Attachment>,
        child: bool,
    ) -> Result<bool, SendRejection> {
        if self.is_remote() {
            let attachments = self.remote_attachments(attachments)?;
            let steer = self.server_steers_queue();
            return self
                .fwd(Command::SendWithAttachments { thread: id, text, attachments, child, steer })
                .map_err(SendRejection::StoreFailed);
        }
        // A send into an idle chat only starts it.
        let into_turn = self.steering_blocker(id).is_none();
        let sent = if child {
            self.send_child_from_user_with_attachments(id, text, attachments)?
        } else {
            self.send_with_attachments(id, text, attachments)?
        };
        if sent && into_turn {
            self.steer_queue(id);
        }
        Ok(sent)
    }

    /// Steers every waiting message that the user wrote into the running turn.
    /// Messages of other chats and host reports stay queued.
    pub fn steer_queue(&mut self, id: ThreadId) -> bool {
        if self.is_remote() {
            return self.server_steers_queue() && self.fwd_bool(Command::SteerQueue { thread: id });
        }
        if self.steering_blocker(id).is_some() {
            return false;
        }
        let Some(thread) = self.chat.thread(id) else {
            return false;
        };
        let Some(ticket) = thread.active_turn().map(|turn| turn.ticket(id)) else {
            return false;
        };
        let waiting: BTreeSet<_> = thread
            .queue
            .iter()
            .filter(|entry| thread.queued_by_user(entry) && self.can_steer(id, entry.id))
            .map(|entry| entry.id)
            .collect();
        if waiting.is_empty() {
            return false;
        }
        let run = self.steer_runs.entry(id).or_insert(SteerRun { ticket, waiting: BTreeSet::new() });
        if run.ticket != ticket {
            *run = SteerRun { ticket, waiting: BTreeSet::new() };
        }
        run.waiting.extend(waiting);
        self.advance_steer_run(id);
        self.touch();
        true
    }

    /// Requests the next message of a run, unless one is still on its way.
    pub(super) fn advance_steer_run(&mut self, id: ThreadId) {
        let Some(run) = self.steer_runs.get(&id) else {
            return;
        };
        let Some(thread) = self.chat.thread(id) else {
            self.steer_runs.remove(&id);
            return;
        };
        if thread.queue.iter().any(|entry| entry.steer.is_some()) {
            return;
        }
        let next = (thread.active_turn().map(|turn| turn.ticket(id)) == Some(run.ticket))
            .then(|| {
                thread
                    .queue
                    .iter()
                    .map(|entry| entry.id)
                    .find(|entry| run.waiting.contains(entry) && self.can_steer(id, *entry))
            })
            .flatten();
        let Some(entry) = next else {
            self.steer_runs.remove(&id);
            return;
        };
        if let Some(run) = self.steer_runs.get_mut(&id) {
            run.waiting.remove(&entry);
        }
        if !self.steer(id, entry) {
            self.steer_runs.remove(&id);
        }
    }

    /// Whether a queued message waits for its turn to be steered.
    #[must_use]
    pub fn steer_waiting(&self, id: ThreadId, entry: QueueEntryId) -> bool {
        if let Some(view) = self.remote_view(id) {
            return view.steer_waiting.contains(&entry);
        }
        self.steer_runs.get(&id).is_some_and(|run| {
            run.waiting.contains(&entry)
                && self
                    .chat
                    .thread(id)
                    .and_then(|thread| thread.active_turn())
                    .is_some_and(|turn| turn.ticket(id) == run.ticket)
        })
    }

    fn server_steers_queue(&self) -> bool {
        self.remote_hello().is_some_and(|hello| hello.protocol >= STEER_QUEUE_PROTOCOL)
    }
}
