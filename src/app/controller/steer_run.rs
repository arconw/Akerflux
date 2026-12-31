//! How waiting messages reach the agent: into the running turn one after
//! another when a tool call ends, or all of the user's at once after an
//! interrupt.

use super::{Controller, SendRejection};
use crate::desktop_sync::{Command, SEND_ALL_PROTOCOL, STEER_QUEUE_PROTOCOL};
use crate::domain::{Attachment, QueueEntryId, SendNowOutcome, ThreadId, ThreadStatus, TurnTicket};
use std::collections::BTreeSet;

/// The messages still to be steered. Each is requested after the previous one
/// was taken, so they arrive in queue order.
pub(super) struct SteerRun {
    ticket: TurnTicket,
    waiting: BTreeSet<QueueEntryId>,
}

impl Controller {
    /// Interrupts the running turn and sends everything the user wrote as one
    /// prompt: the waiting messages, then `typed`. With neither, nothing is
    /// interrupted and `false` is returned.
    pub(crate) fn send_all(
        &mut self,
        id: ThreadId,
        typed: Option<(String, Vec<Attachment>)>,
        child: bool,
    ) -> Result<bool, SendRejection> {
        if self.is_remote() {
            let sends_all = self.remote_hello().is_some_and(|hello| hello.protocol >= SEND_ALL_PROTOCOL);
            // An older server only queues.
            if !sends_all {
                return typed.map_or(Ok(false), |(text, attachments)| self.send_typed(id, text, attachments, child));
            }
            let (text, attachments) = match typed {
                Some((text, attachments)) => (Some(text), self.remote_attachments(attachments)?),
                None => (None, Vec::new()),
            };
            return self
                .fwd(Command::SendAll { thread: id, text, attachments, child })
                .map_err(SendRejection::StoreFailed);
        }
        let Some(thread) = self.chat.thread(id) else {
            return Ok(false);
        };
        if self.agents.is_missing(thread.agent) {
            return Err(SendRejection::MissingConnector);
        }
        if let Some((text, attachments)) = typed {
            if thread.status == ThreadStatus::Idle && thread.queue.is_empty() {
                return self.send_typed(id, text, attachments, child);
            }
            self.set_collecting(id, true);
            let sent = self.send_typed(id, text, attachments, child);
            self.set_collecting(id, false);
            if !sent? {
                return Ok(false);
            }
        }
        let Some(thread) = self.chat.thread(id) else {
            return Ok(false);
        };
        let entries: BTreeSet<_> = thread
            .queue
            .iter()
            .filter(|entry| thread.queued_by_user(entry))
            .map(|entry| entry.id)
            .collect();
        let agent_turn = self.agent_turn(id).is_some();
        match self.chat.send_together(id, entries) {
            None | Some(SendNowOutcome::NotFound | SendNowOutcome::NotAllowed) => return Ok(false),
            Some(SendNowOutcome::Started(effect)) => self.dispatch(effect),
            Some(SendNowOutcome::Cancelling(effect)) => {
                self.dispatch(effect);
                if agent_turn {
                    self.cancel_agent_turn(id);
                }
            }
            Some(SendNowOutcome::Deferred) => {}
        }
        self.steer_runs.remove(&id);
        // The message that was edited is sent as it is now.
        self.queue_holds.retain(|_, (thread, _)| *thread != id);
        self.touch();
        Ok(true)
    }

    fn send_typed(
        &mut self,
        id: ThreadId,
        text: String,
        attachments: Vec<Attachment>,
        child: bool,
    ) -> Result<bool, SendRejection> {
        if child {
            self.send_child_from_user_with_attachments(id, text, attachments)
        } else {
            self.send_with_attachments(id, text, attachments)
        }
    }

    fn set_collecting(&mut self, id: ThreadId, collecting: bool) {
        if let Some(thread) = self.chat.thread_mut(id) {
            thread.collecting = collecting;
        }
    }

    /// Keeps the message that a window edits, and the ones after it, from being
    /// sent. `owner` names the window of a server; `None` releases what it held.
    pub(crate) fn hold_queue(&mut self, owner: Option<u64>, hold: Option<(ThreadId, QueueEntryId)>) {
        if self.is_remote() {
            if self.remote_hello().is_some_and(|hello| hello.protocol >= SEND_ALL_PROTOCOL) {
                let _ = self.fwd_unit(Command::HoldQueue { hold });
            }
            return;
        }
        let previous = match hold {
            Some(hold) => self.queue_holds.insert(owner, hold),
            None => self.queue_holds.remove(&owner),
        };
        if previous == hold {
            return;
        }
        for (thread, _) in previous.into_iter().chain(hold) {
            self.apply_holds(thread);
        }
    }

    /// Releases the holds of windows that are gone.
    pub(crate) fn release_queue_holds(&mut self, open: impl Fn(u64) -> bool) {
        let gone: Vec<_> = self
            .queue_holds
            .keys()
            .copied()
            .filter(|owner| owner.is_some_and(|owner| !open(owner)))
            .collect();
        for owner in gone {
            self.hold_queue(owner, None);
        }
    }

    fn apply_holds(&mut self, id: ThreadId) {
        let held = self
            .queue_holds
            .values()
            .filter(|(thread, _)| *thread == id)
            .map(|(_, entry)| *entry)
            .collect();
        if let Some(thread) = self.chat.thread_mut(id) {
            thread.held = held;
        }
        // The turn may have ended while the message was edited.
        self.dispatch_next_queued(id);
        self.touch();
    }

    /// Steers the waiting messages now that a tool call has ended,
    /// unless the queue is paused.
    pub(super) fn steer_at_tool_boundary(&mut self, id: ThreadId) {
        if self.chat.thread(id).is_some_and(|thread| !thread.dispatch_paused && !thread.queue.is_empty()) {
            self.steer_queue(id);
        }
    }

    /// Steers every waiting message of the user and of agents into the running
    /// turn. Host reports and messages sent to wait for its end stay queued.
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
        // A slash command and what follows it wait for their own prompt.
        let waiting: BTreeSet<_> = thread
            .before_held()
            .filter(|entry| entry.steers())
            .take_while(|entry| !is_command(&entry.text))
            .filter(|entry| self.can_steer(id, entry.id))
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
                    .before_held()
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

/// Whether a message is a slash command, which an agent only runs when it is
/// the whole prompt. A path at the start of a message is not one.
fn is_command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .and_then(|word| word.strip_prefix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}
