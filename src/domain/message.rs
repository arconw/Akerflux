//! Transcript messages kept independently of Slint and ACP wire types.

use super::{
    Attachment,
    ids::{MessageId, ThreadId, TurnId},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A PNG screenshot kept with its prompt through queuing and persistence.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Screenshot(Arc<str>);

impl Screenshot {
    // Leave room for base64 expansion, prompt text and ACP framing.
    pub(crate) const MAX_TOTAL_ENCODED_LEN: usize = 6 * 1024 * 1024;
    pub(crate) const MAX_ENCODED_LEN: usize = 4 * 1024 * 1024;

    pub fn from_png(bytes: &[u8]) -> Self {
        Self(STANDARD.encode(bytes).into())
    }

    pub(crate) fn from_base64(data: String) -> Self {
        Self(data.into())
    }

    pub(crate) fn base64(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Screenshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Screenshot")
            .field("encoded_len", &self.0.len())
            .finish()
    }
}

/// What a transcript entry represents. Streaming updates in later tasks merge
/// into an entry through its stable [`MessageId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    User,
    Agent,
    Thinking,
    Plan,
    Tool,
    Compacted,
    Error,
    Notice,
}

/// Lifecycle of a tool call rendered as a transcript entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Completed,
    Failed,
}

/// Tool-specific fields of a [`MessageKind::Tool`] entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolState {
    pub title: String,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<String>,
}

/// Host-authenticated provenance for a prompt or transcript record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageOrigin {
    User,
    Host,
    Agent {
        thread: ThreadId,
        title: String,
        role: Option<String>,
        agent: String,
    },
}

impl MessageOrigin {
    /// Goes after an agent's message in what the receiving agent gets, which
    /// otherwise reads like the user's. The transcript shows the sender itself.
    pub(crate) fn sender_note(&self) -> Option<String> {
        let Self::Agent { thread, title, .. } = self else {
            return None;
        };
        Some(format!(
            "[Akerflux] The message above is from agent chat #{} \"{title}\", not from the user.",
            thread.get()
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerDirection {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerStatus {
    Queued,
    Delivered,
    Dropped,
}

/// Stable receipt shared by the sender and recipient records for a peer send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMessage {
    pub id: String,
    pub direction: PeerDirection,
    pub recipient_thread: ThreadId,
    pub status: PeerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A durable, non-scheduling notice about a peer delivery outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerNotice {
    pub sender_thread: ThreadId,
    pub recipient_thread: ThreadId,
    pub reason: String,
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// Host wall-clock time is persisted so coalescing survives reconnects.
    #[serde(default)]
    pub started_at_ms: u64,
}

/// Fields supplied by a tool create/update notification. Absent fields leave
/// the existing tool state untouched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolUpdate {
    pub title: Option<String>,
    pub status: Option<ToolStatus>,
    pub text: Option<String>,
    pub raw_input: Option<String>,
    pub raw_output: Option<String>,
}

/// A snapshot shares message bodies with the live chat. Streaming or editing
/// detaches only the affected message while a writer still holds the old one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Message(Arc<MessageData>);

impl std::ops::Deref for Message {
    type Target = MessageData;

    fn deref(&self) -> &MessageData {
        &self.0
    }
}

impl std::ops::DerefMut for Message {
    fn deref_mut(&mut self) -> &mut MessageData {
        Arc::make_mut(&mut self.0)
    }
}

/// One transcript entry. `turn` is the turn that produced it; user prompts and
/// completed-turn anchors share that identity. `stream_id` is the adapter's
/// message or tool-call identity, used to merge deltas and reconcile tools.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageData {
    pub id: MessageId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    pub kind: MessageKind,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<Screenshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MessageOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerMessage>,
    /// Whether the chats had the same rank when the receipt was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) peer_receipt_same_rank: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_notice: Option<PeerNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_hops: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peer_chain: Vec<ThreadId>,
}

/// One reconciled entry from an adapter's replayed session history. The
/// controller builds these from ACP updates without depending on wire types.
/// Tool updates keep unspecified fields optional so replay merges by tool-call
/// identity without inventing a title or status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEntry {
    Text {
        kind: MessageKind,
        stream_id: Option<String>,
        text: String,
        screenshots: Vec<Screenshot>,
    },
    Tool {
        stream_id: String,
        text: Option<String>,
        title: Option<String>,
        status: Option<ToolStatus>,
        raw_input: Option<String>,
        raw_output: Option<String>,
    },
}

impl HistoryEntry {
    #[must_use]
    pub fn text(kind: MessageKind, stream_id: Option<String>, text: impl Into<String>) -> Self {
        Self::Text {
            kind,
            stream_id,
            text: text.into(),
            screenshots: Vec::new(),
        }
    }

    #[must_use]
    pub fn tool(stream_id: impl Into<String>, update: ToolUpdate) -> Self {
        Self::Tool {
            stream_id: stream_id.into(),
            text: update.text,
            title: update.title,
            status: update.status,
            raw_input: update.raw_input,
            raw_output: update.raw_output,
        }
    }
}

/// Starts every line of a subagent reply inside a host notice, so the reply
/// cannot imitate a host line.
pub(crate) const REPLY_QUOTE: &str = "  > ";

/// The question that ends a reply, with the options listed below it.
///
/// Akerflux asks subagents to end a reply with their question, so nothing but
/// a list may follow it.
pub(crate) fn closing_question(text: &str) -> Option<&str> {
    let text = text.trim_end();
    let mut end = text.len();
    let mut question = None;
    loop {
        let start = text[..end].rfind('\n').map_or(0, |index| index + 1);
        let line = &text[start..end];
        let words = line.trim_end_matches(|last: char| {
            last.is_whitespace() || matches!(last, '*' | '_' | '`' | '"' | '\'' | ')' | '»' | '”' | '’')
        });
        let below = is_list_line(line);
        if words.ends_with(['?', '？', '؟']) || question.is_some() && !line.trim().is_empty() {
            question = Some(start);
        }
        // A question inside a list brings the lines above it along.
        let done = if question.is_some() { !below } else { !below && !line.trim().is_empty() };
        if start == 0 || done {
            return question.map(|start| text[start..].trim());
        }
        end = start - 1;
    }
}

fn is_list_line(line: &str) -> bool {
    let item = line.trim_start();
    let number = item.trim_start_matches(|first: char| first.is_ascii_digit());
    let letter = item.strip_prefix(|first: char| first.is_ascii_alphabetic());
    let marked = |rest: &str, marks: &[&str]| marks.iter().any(|mark| rest.starts_with(mark));
    marked(item, &["- ", "* ", "+ ", "• "])
        || number.len() < item.len() && marked(number, &[". ", ") "])
        || letter.is_some_and(|rest| marked(rest, &[". ", ") "]))
        || !item.is_empty() && (line.starts_with("  ") || line.starts_with('\t'))
}

impl Message {
    pub(crate) fn images(&self) -> impl Iterator<Item = &Screenshot> {
        self.attachments
            .iter()
            .filter_map(Attachment::image)
            .chain(&self.screenshots)
    }

    /// A prompt the host wrote for the agent, such as a subagent update. The
    /// chat does not show it. Receipts of sent peer messages are not prompts.
    pub(crate) fn is_host_prompt(&self) -> bool {
        self.host && self.kind == MessageKind::User && self.peer.is_none()
    }

    pub(crate) fn has_content(&self) -> bool {
        !self.text.trim().is_empty() || !self.screenshots.is_empty()
    }

    #[must_use]
    pub fn new(id: MessageId, turn: Option<TurnId>, kind: MessageKind, text: String) -> Self {
        Self(Arc::new(MessageData {
            id,
            turn,
            kind,
            text,
            screenshots: Vec::new(),
            attachments: Vec::new(),
            tool: None,
            stream_id: None,
            host: false,
            origin: None,
            peer: None,
            peer_receipt_same_rank: None,
            peer_notice: None,
            peer_hops: None,
            peer_chain: Vec::new(),
        }))
    }

    #[must_use]
    pub fn user(id: MessageId, turn: TurnId, text: String) -> Self {
        Self::new(id, Some(turn), MessageKind::User, text)
    }
}

#[cfg(test)]
mod question_tests {
    use super::closing_question;

    #[test]
    fn a_question_at_the_end_of_a_reply_is_found() {
        for (reply, question) in [
            ("Done.\n\nShould I push it?", "Should I push it?"),
            ("**Which database?**\n", "**Which database?**"),
            ("Report\nWhich one?\n\n1. SQLite\n2. Postgres,\n   as before", "Which one?\n\n1. SQLite\n2. Postgres,\n   as before"),
            ("Which one?\n- a) old\n- b) new", "Which one?\n- a) old\n- b) new"),
            ("Two things:\n- Push it?\n- Tag it?", "Two things:\n- Push it?\n- Tag it?"),
            ("どちらにしますか？", "どちらにしますか？"),
        ] {
            assert_eq!(closing_question(reply), Some(question), "{reply}");
        }
    }

    #[test]
    fn other_replies_have_no_closing_question() {
        for reply in [
            "",
            "Done.",
            "Why did it fail? The path was wrong.",
            "Why did it fail?\nThe path was wrong.",
            "What changed?\n\n- the parser\n\nAll tests pass.",
            "- the parser\n- the tests",
            "Should it?\nOK. Done",
            "```\nmatch?\n```",
        ] {
            assert_eq!(closing_question(reply), None, "{reply}");
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn snapshot_keeps_the_same_json_while_the_live_message_changes() {
        let mut live = Message::new(MessageId::new(1), None, MessageKind::Tool, "result".into());
        live.tool = Some(ToolState {
            title: "check".into(),
            status: ToolStatus::Running,
            raw_input: Some("command".into()),
            raw_output: Some("output".repeat(10_000)),
        });
        let saved = live.clone();
        assert!(Arc::ptr_eq(&saved.0, &live.0));
        let original = serde_json::to_string(&*live).unwrap();
        live.text.push_str(" continued");
        live.tool.as_mut().unwrap().raw_output = None;
        assert_eq!(serde_json::to_string(&saved).unwrap(), original);
        assert_eq!(serde_json::from_str::<Message>(&original).unwrap(), saved);
        assert_ne!(saved, live);
    }
}
