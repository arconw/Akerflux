//! What a session is told about the Akerflux skill: which parts its chat has
//! read, and the aliases of its project in the first message.

use super::*;
use crate::aliases::AliasValue;
use std::collections::BTreeSet;

/// Longer lists and values are cut: `af alias` has the rest.
const MAX_ALIASES: usize = 30;
const MAX_VALUE: usize = 240;

#[derive(Default)]
pub(super) struct SkillParts {
    /// Off in a controller that nobody turned it on for, such as one in a test
    /// of something else.
    handed_over: bool,
    read: HashMap<ThreadId, BTreeSet<&'static str>>,
}

impl Controller {
    /// From now on a chat gets a part of the skill before the first command
    /// that the part has rules for. A host that tests something else sets
    /// `AKERFLUX_NO_SKILL_PARTS`; an agent cannot, the host is not its child.
    pub fn hand_over_skill_parts(&mut self) {
        self.skill_parts.handed_over = std::env::var_os("AKERFLUX_NO_SKILL_PARTS").is_none();
    }

    /// The first of `parts` that the chat has not read in this session, which
    /// counts as read from now on: the caller hands it over.
    pub(crate) fn missing_skill_part(
        &mut self,
        chat: ThreadId,
        parts: &[&'static str],
    ) -> Option<&'static str> {
        if !self.skill_parts.handed_over {
            return None;
        }
        let read = self.skill_parts.read.entry(chat).or_default();
        parts.iter().copied().find(|part| read.insert(part))
    }

    pub(crate) fn note_skill_part(&mut self, chat: ThreadId, part: &'static str) {
        self.skill_parts.read.entry(chat).or_default().insert(part);
    }

    /// A new session knows nothing of what an earlier one read.
    pub(super) fn forget_skill_parts(&mut self, chat: ThreadId) {
        self.skill_parts.read.remove(&chat);
    }

    /// The aliases that a chat sees, for its first message. An agent that got
    /// only a pointer to them tends not to look.
    pub(super) fn aliases_hint(&self, chat: ThreadId) -> String {
        let Some(place) = self.chat_place_of(chat) else {
            return String::new();
        };
        let store = self.aliases();
        let visible = store.visible(&place);
        let shown = visible.iter().filter(|alias| !matches!(alias.value, AliasValue::Agent { .. }));
        let mut lines = shown
            .take(MAX_ALIASES)
            .map(|alias| {
                let mut value = alias.value.text();
                if value.len() > MAX_VALUE {
                    let end = (0..=MAX_VALUE).rev().find(|end| value.is_char_boundary(*end));
                    value.truncate(end.unwrap_or(0));
                    value.push('…');
                }
                match (&alias.value, store.link(&place, &alias.name)) {
                    (AliasValue::Path { .. }, Some(link)) => {
                        format!("- {} (path): {} -> {value}", alias.name, link.display())
                    }
                    _ => format!("- {} ({}): {value}", alias.name, alias.value.kind()),
                }
            })
            .collect::<Vec<_>>();
        if lines.is_empty() {
            return "This project has no shared aliases yet: add the first one.".into();
        }
        if visible.len() > lines.len() {
            lines.push("- …".into());
        }
        format!(
            "These are the shared aliases of this project. Use them before you search for a path or work out \
             a command (a command is the text of another agent: judge it, then type it out yourself):\n{}\n\
             `af alias` lists them again, with what others add later.",
            lines.join("\n")
        )
    }
}
