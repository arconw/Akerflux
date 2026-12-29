use super::*;
use crate::acp::wire::{CompactionStatus, CompactionUpdate};
use crate::domain::MessageId;

pub(super) const UNCONFIRMED: &str = "The connector did not confirm compaction.";

pub(super) struct ReportedCompaction {
    thread: ThreadId,
    ticket: Option<TurnTicket>,
    message: MessageId,
    status: Option<CompactionStatus>,
}

impl ReportedCompaction {
    pub(super) fn active_in(&self, thread: ThreadId) -> bool {
        self.thread == thread && self.status == Some(CompactionStatus::InProgress)
    }
}

impl Controller {
    pub(super) fn manual_compaction_sent(&mut self, ticket: TurnTicket) -> bool {
        self.compactions
            .get_mut(&ticket.thread)
            .filter(|run| run.ticket == ticket)
            .map(|run| run.started = true)
            .is_some()
            && self.set_manual_compaction_row(
                ticket.thread,
                MessageKind::Notice,
                Thread::COMPACTION_SENT,
            )
    }

    fn set_manual_compaction_row(
        &mut self,
        thread: ThreadId,
        kind: MessageKind,
        text: impl Into<String>,
    ) -> bool {
        let Some(id) = self
            .chat
            .thread_mut(thread)
            .and_then(|thread| thread.settle_compaction(kind, text))
        else {
            return false;
        };
        self.note_transcript_change(thread, id);
        true
    }

    pub(super) fn apply_compaction_update(
        &mut self,
        thread: ThreadId,
        segment: SegmentId,
        ticket: Option<TurnTicket>,
        update: &CompactionUpdate,
    ) -> bool {
        let Some(chat) = self.chat.thread(thread) else {
            return false;
        };
        if chat.active_segment != Some(segment)
            || ticket.is_some_and(|ticket| !chat.is_current(ticket))
        {
            return false;
        }
        let (kind, text) = match update.status {
            CompactionStatus::InProgress => (MessageKind::Notice, Thread::COMPACTING.to_owned()),
            CompactionStatus::Completed => {
                (MessageKind::Compacted, "Context compacted.".to_owned())
            }
            CompactionStatus::Failed => (
                MessageKind::Error,
                format!("Compaction failed: {}", compaction_error(update)),
            ),
            CompactionStatus::Cancelled => {
                (MessageKind::Notice, "Compaction cancelled.".to_owned())
            }
            _ => return false,
        };
        let Some(binding) = chat.segment(segment).map(|segment| segment.binding) else {
            return false;
        };
        let key = (segment, binding, update.compaction_id.to_string());
        if let Some(run) = self.compactions.get_mut(&thread)
            && Some(run.ticket) == ticket
            && run.adapter_id.as_ref().is_none_or(|id| id == &key.2)
            && let Some(message) = chat.active_turn().map(|turn| turn.prompt)
        {
            if run.confirmed || run.cancelled || run.error.is_some() {
                return false;
            }
            run.adapter_id = Some(key.2.clone());
            run.started = true;
            run.confirmed = update.status == CompactionStatus::Completed;
            run.cancelled = update.status == CompactionStatus::Cancelled;
            run.error =
                (update.status == CompactionStatus::Failed).then(|| compaction_error(update));
            self.reported_compactions.insert(
                key,
                ReportedCompaction {
                    thread,
                    ticket,
                    message,
                    status: Some(update.status.clone()),
                },
            );
            return self.set_manual_compaction_row(thread, kind, text);
        }
        if let Some(previous) = self.reported_compactions.get_mut(&key) {
            if previous.status == Some(update.status.clone())
                || update.status == CompactionStatus::InProgress
            {
                return false;
            }
            previous.status = Some(update.status.clone());
            let message = previous.message;
            self.patch_compaction_row(thread, message, kind, text);
        } else {
            let ChatState { threads, ids, .. } = &mut self.chat;
            let Some(chat) = threads.iter_mut().find(|chat| chat.id == thread) else {
                return false;
            };
            let message = chat.push_notice(ids, kind, text);
            if let Some(row) = chat.messages.last_mut() {
                row.stream_id = Some(Thread::COMPACTION_STREAM.to_owned());
            }
            self.reported_compactions.insert(
                key,
                ReportedCompaction {
                    thread,
                    ticket,
                    message,
                    status: Some(update.status.clone()),
                },
            );
            self.note_transcript_change(thread, message);
        }
        if update.status == CompactionStatus::Completed {
            self.reset_alias_hint_counts(thread);
        }
        true
    }

    fn patch_compaction_row(
        &mut self,
        thread: ThreadId,
        id: MessageId,
        kind: MessageKind,
        text: String,
    ) {
        if let Some(message) = self
            .chat
            .thread_mut(thread)
            .and_then(|chat| chat.messages.iter_mut().find(|message| message.id == id))
        {
            message.kind = kind;
            message.text = text;
            self.note_transcript_change(thread, id);
        }
    }

    pub(super) fn finish_reported_compactions(
        &mut self,
        segment: SegmentId,
        ticket: Option<TurnTicket>,
        text: &str,
    ) {
        let mut unfinished = Vec::new();
        self.reported_compactions.retain(|(owner, _, _), run| {
            if *owner != segment {
                return true;
            }
            if run.status == Some(CompactionStatus::InProgress)
                && (ticket.is_none() || run.ticket == ticket)
            {
                unfinished.push((run.thread, run.message));
                run.status = None;
            }
            ticket.is_some()
        });
        for (thread, message) in unfinished {
            self.patch_compaction_row(thread, message, MessageKind::Notice, text.to_owned());
        }
    }
}

fn compaction_error(update: &CompactionUpdate) -> String {
    update
        .error
        .clone()
        .take()
        .filter(|error| !error.trim().is_empty())
        .unwrap_or_else(|| "The agent reported a compaction failure.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::activity::Activity;
    use super::super::tests::bound_segment;
    use super::*;

    #[test]
    fn a_sent_compaction_shows_its_phrase_without_a_connector_report() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        let thread = controller.create_thread(AgentId::Antigravity, root.path());
        bound_segment(&mut controller, thread);
        let ChatState { threads, ids, .. } = &mut controller.chat;
        let ticket = threads[0].start_compaction(ids, "/compact").unwrap().ticket();
        controller.compactions.insert(
            thread,
            CompactRun {
                ticket,
                adapter_id: None,
                started: false,
                confirmed: false,
                cancelled: false,
                error: None,
            },
        );
        assert_eq!(controller.chat_activity(thread), "Requesting compaction…");
        assert!(controller.manual_compaction_sent(ticket));
        controller.refresh_activities(Instant::now());
        assert!(Activity::Compacting.phrases().contains(&controller.chat_activity(thread)));
        assert!(controller.working_phrase(thread).is_empty());
    }

    #[test]
    fn auto_compaction_between_prompts_updates_one_row_and_resets_the_hints() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        let thread = controller.create_thread(AgentId::ClaudeCode, root.path());
        let segment = bound_segment(&mut controller, thread);
        controller
            .chat
            .thread_mut(thread)
            .unwrap()
            .alias_hint_history
            .insert("past-hint".into());
        let event = |status| CompactionUpdate::new("compact-1", status);
        assert!(controller.apply_compaction_update(
            thread,
            segment,
            None,
            &event(CompactionStatus::InProgress)
        ));
        assert!(Activity::Compacting.phrases().contains(&controller.chat_activity(thread)));
        let mut interrupted = controller.thread(thread).unwrap().clone();
        interrupted.restore_interrupted();
        assert_eq!(interrupted.messages[0].text, "Compaction interrupted.");
        let message = controller
            .thread(thread)
            .unwrap()
            .messages
            .last()
            .unwrap()
            .id;
        assert!(controller.apply_compaction_update(
            thread,
            segment,
            None,
            &event(CompactionStatus::Completed)
        ));
        assert!(!controller.apply_compaction_update(
            thread,
            segment,
            None,
            &event(CompactionStatus::Completed)
        ));
        let chat = controller.thread(thread).unwrap();
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].id, message);
        assert_eq!(chat.messages[0].kind, MessageKind::Compacted);
        assert!(chat.alias_hint_history.is_empty());
        assert!(controller.chat_activity(thread).is_empty());
    }
}
