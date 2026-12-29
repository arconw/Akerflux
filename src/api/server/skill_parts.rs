//! Hands a chat the part of the Akerflux skill that has the rules for a
//! command, before the first such command of its session runs.

use super::*;
use crate::skill_parts::{Target, handed_over, part, required};

impl ApiServer {
    /// Refuses the operation once with the part that the calling chat has not
    /// read. Text in a guide can only ask an agent to read first.
    pub(super) fn hand_over_skill_part(
        caller: &Caller,
        operation: &str,
        params: &Params,
        controller: &mut Controller,
    ) -> Result<(), ApiError> {
        let Caller::Parent { thread: chat, .. } = caller else {
            return Ok(());
        };
        // A subagent is refused anyway: it creates nobody.
        let child = controller.thread(*chat).is_some_and(|chat| chat.subagent.is_some());
        if child && operation == "subagents.create" {
            return Ok(());
        }
        let target = params.optional_u64("thread").ok().flatten().map(ThreadId::new);
        let target = match target.filter(|target| target != chat).and_then(|id| controller.thread(id)) {
            Some(thread) if thread.subagent.as_ref().is_some_and(|child| child.parent == *chat) => {
                let worked = !thread.completed_turns.is_empty() || thread.active_turn().is_some();
                if worked { Target::Child } else { Target::None }
            }
            Some(_) => Target::Peer,
            None => Target::None,
        };
        let parts = required(operation, &params.value, target);
        let Some(missing) = controller.missing_skill_part(*chat, parts).and_then(part) else {
            return Ok(());
        };
        Err(ApiError::invalid_state(handed_over(missing))
            .with_details(json!({ crate::skill_parts::DETAIL: missing.name })))
    }

    /// `skills.show` with `part`: the text, and the chat has read it.
    pub(super) fn show_skill_part(
        caller: &Caller,
        name: &str,
        controller: &mut Controller,
    ) -> Result<Value, ApiError> {
        let found = part(name).ok_or_else(|| {
            ApiError::not_found(format!("The Akerflux skill has no part {name}. Its parts: {}.", crate::skill_parts::names()))
        })?;
        if let Caller::Parent { thread, .. } = caller {
            controller.note_skill_part(*thread, found.name);
        }
        Ok(json!({ "skill": { "name": "akerflux", "part": found.name }, "content": found.text }))
    }
}
