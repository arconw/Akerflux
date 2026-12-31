//! The wire types between a window and its server: `desktop.sync` brings what
//! changed, `desktop.command` runs one controller action on the server.
//!
//! The window keeps a replica of the controller. Only the server owns the
//! store, the agents and everything that keeps work moving.

// Settings types of the controller travel in these crate-wide messages.
#![allow(private_interfaces)]

use crate::agents::AgentId;
use crate::app::{
    ConfigSelection, DropSpot, ImportState, PermissionId, PermissionView, SessionConfigState,
    WorkspaceProblem,
};
use crate::domain::{Attachment, Message, QueueEntryId, Thread, ThreadId, TurnId};
use crate::managed::ManagedStatus;
use crate::store::{AgentSetting, AgentSettings, PolicySettings};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Messages of other chats that a window keeps for the sidebar.
pub const TAIL_MESSAGES: usize = 3;
/// About this many bytes of transcript go into one sync reply.
pub const TRANSCRIPT_BUDGET: usize = 4 * 1024 * 1024;
/// About this many bytes of the latest messages go first when a chat opens, so
/// that it can be read while the older ones follow.
pub const NEWEST_TRANSCRIPT_BUDGET: usize = 256 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncRequest {
    /// Chats whose whole transcript the window keeps: the one on screen first.
    #[serde(default)]
    pub open: Vec<ThreadId>,
    /// The window can take a transcript from its latest messages back to the
    /// first. Servers from before it ignore it and send from the first one.
    #[serde(default)]
    pub newest_first: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncReply {
    /// The first reply on a connection replaces everything the window had.
    #[serde(default)]
    pub full: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Vec<ThreadId>>,
    /// `Some(None)` clears the selection; a missing field leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub selection: Option<Option<ThreadId>>,
    /// Changed chats. Their messages are the last few, or none for open chats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<Thread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<ThreadId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transcripts: Vec<TranscriptDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<(ThreadId, ThreadView)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Box<SettingsMirror>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<Box<GlobalView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffs: Option<Box<DiffMirror>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Box<ScriptsMirror>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktrees: Option<Box<WorktreesMirror>>,
    /// A chat that a terminal command or agent asked windows to show, by
    /// number, so each window follows a new request once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<(u64, ThreadId)>,
    /// More transcript waits; ask again at once.
    #[serde(default)]
    pub more: bool,
    /// Exit Akerflux stops the server: its windows close now. Older windows
    /// ignore it and see the server go away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exiting: bool,
}

impl SyncReply {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.full
            && self.order.is_none()
            && self.selection.is_none()
            && self.threads.is_empty()
            && self.removed.is_empty()
            && self.transcripts.is_empty()
            && self.views.is_empty()
            && self.settings.is_none()
            && self.global.is_none()
            && self.diffs.is_none()
            && self.scripts.is_none()
            && self.worktrees.is_none()
            && self.show.is_none()
            && !self.exiting
    }
}

/// Script runs and the scripts of the server's chats.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptsMirror {
    pub(crate) reports: Vec<crate::script_runs::ScriptReport>,
    pub index: Option<PathBuf>,
    pub last_started: Option<String>,
    pub failures: Vec<String>,
    pub entries: Vec<crate::scripts::ScopedScript>,
    pub load_error: Option<String>,
}

/// The worktrees of every project and the search for old build folders.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorktreesMirror {
    pub rows: Vec<(PathBuf, crate::worktrees::Worktree, crate::worktrees::Live)>,
    pub cleaning: Vec<(PathBuf, crate::worktrees::Cleaning)>,
    pub checking: bool,
}

/// Messages from `from` on replace the window's copy; `len` is the length on
/// the server, so a shorter transcript is cut. With a `part`, the copy may
/// start after the first message, and `from` still counts from that one.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscriptDelta {
    pub thread: ThreadId,
    pub from: usize,
    pub messages: Vec<Message>,
    pub len: usize,
    /// The window has the whole transcript after this delta.
    pub complete: bool,
    /// Set for a window that asks for the newest messages first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<TranscriptPart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptPart {
    /// The messages are the whole new copy.
    Newest,
    /// The messages go before the copy.
    Older,
    /// The messages replace the copy from `from` on.
    Change,
}

/// What a window shows about a chat that only the server can tell, because it
/// depends on live agents.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadView {
    pub state: String,
    pub activity: String,
    /// What the running turn does, for the indicator.
    #[serde(default)]
    pub working: String,
    pub compact_error: Option<String>,
    pub config: SessionConfigState,
    pub permission: Option<PermissionView>,
    pub notice: Option<String>,
    #[serde(default)]
    pub sign_in_required: Option<AgentId>,
    pub cli_pending: bool,
    pub cli_error: Option<String>,
    pub job_note: String,
    pub transcript_loading: bool,
    pub needs_history: bool,
    pub steerable: Vec<QueueEntryId>,
    /// Queued messages that follow the one being steered.
    #[serde(default)]
    pub steer_waiting: Vec<QueueEntryId>,
    pub live_requests: Vec<String>,
    #[serde(default)]
    pub advertised_skills: Vec<String>,
    /// The chat's MCP connections changed since its agent started.
    #[serde(default)]
    pub mcp_pending: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsMirror {
    pub agents: AgentSettings,
    pub policy: PolicySettings,
    pub skills: crate::skills::SkillsSettings,
    pub managed: crate::managed::ManagedSettings,
    /// Where the server keeps the adapters it installed.
    #[serde(default)]
    pub managed_root: Option<PathBuf>,
    pub ids: crate::domain::IdGenerator,
    #[serde(default)]
    pub(crate) projects: Option<crate::store::ProjectSettings>,
    #[serde(default)]
    pub projects_error: Option<String>,
    // Kept outside projects so older windows can still read their settings.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) project_git: std::collections::BTreeMap<PathBuf, crate::store::GitSettings>,
    #[serde(default)]
    pub aliases: Vec<crate::aliases::Alias>,
    #[serde(default)]
    pub mcp: Option<crate::mcp::connections::Connections>,
    #[serde(default)]
    pub mcp_error: Option<String>,
    #[serde(default)]
    pub issue_settings: std::collections::BTreeMap<PathBuf, crate::issues::Settings>,
    #[serde(default)]
    pub issues_revision: u64,
    #[serde(default)]
    pub mcp_revision: u64,
    #[serde(default)]
    pub storage_revision: u64,
    #[serde(default)]
    pub ui: Option<crate::store::UiSettings>,
    /// The interface settings that the API changed last, by number.
    #[serde(default)]
    pub ui_api: (u64, Vec<String>),
    #[serde(default)]
    pub voice: crate::voice::VoiceSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GlobalView {
    pub workspace_problem: Option<WorkspaceProblem>,
    pub import: ImportState,
    /// Each connector's status and whether its package works.
    pub managed: Vec<(AgentId, ManagedStatus, bool)>,
    #[serde(default)]
    pub connectors_needing_sign_in: Vec<AgentId>,
    /// Adapter updates and the offer to install them.
    #[serde(default)]
    pub updates: UpdatesMirror,
    pub startup_error: Option<String>,
    pub profile: PathBuf,
    pub work_in_progress: usize,
    pub approvals: serde_json::Value,
    pub import_marks: Vec<crate::app::ImportRowMark>,
    pub import_complete: bool,
}

/// What the server knows about adapter updates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdatesMirror {
    pub open: bool,
    pub phase: crate::app::UpdatePhase,
    pub rows: Vec<crate::app::AdapterUpdate>,
    pub checking: bool,
    pub failed: bool,
    /// When the last check ended, in seconds since the Unix epoch.
    pub checked_at: Option<u64>,
    /// The update each connector card offers.
    pub offered: Vec<crate::app::AdapterUpdate>,
}

impl Default for UpdatesMirror {
    fn default() -> Self {
        Self {
            open: false,
            phase: crate::app::UpdatePhase::Available,
            rows: Vec::new(),
            checking: false,
            failed: false,
            checked_at: None,
            offered: Vec::new(),
        }
    }
}

/// The diffs the server read, by folder, and which chat shows which folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiffMirror {
    pub diffs: Vec<(PathBuf, crate::app::DiffSnapshot)>,
    pub folders: Vec<(ThreadId, PathBuf)>,
    pub open: Option<PathBuf>,
}

/// Reads a field that is there, `null` included, as `Some`, so that an
/// optional value keeps "set to nothing" apart from "not sent".
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// The version of what windows and servers send each other. A window and a
/// server of different builds work together while each is inside the other's
/// range, so a new window needs no new server. Raise it when the other side
/// can no longer read what this build sends, and move [`OLDEST_SERVER`] or
/// [`OLDEST_WINDOW`] when this build can no longer read the other side.
/// `tests::the_window_protocol_changes_only_on_purpose` notices changes.
pub const PROTOCOL: u32 = 8;
/// The oldest server protocol a window of this build works with.
pub const OLDEST_SERVER: u32 = 1;
/// The oldest window protocol a server of this build serves.
pub const OLDEST_WINDOW: u32 = 1;
/// The first protocol whose servers answer [`Call::Folders`].
pub const FOLDERS_PROTOCOL: u32 = 2;
/// The first protocol whose servers answer [`Call::Models`].
pub const MODELS_PROTOCOL: u32 = 3;
/// The first protocol that mirrors connector sign-in status.
pub const CONNECTOR_SIGN_IN_PROTOCOL: u32 = 4;
/// The first protocol that supports editing project Git settings.
pub const PROJECT_GIT_PROTOCOL: u32 = 5;
/// The first protocol whose servers steer a whole queue.
pub const STEER_QUEUE_PROTOCOL: u32 = 6;
/// The first protocol whose servers keep and fill the fields of a script.
pub const SCRIPT_FIELDS_PROTOCOL: u32 = 7;
/// The first protocol whose servers interrupt and send a whole queue, and hold
/// the message that a window edits.
pub const SEND_ALL_PROTOCOL: u32 = 8;

/// Whether this window and its server work together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compatibility {
    Fits,
    /// The server is too old for this window: update the server.
    ServerOutdated,
    /// The server no longer serves this window: update the window.
    WindowOutdated,
}

#[must_use]
pub fn compatibility(hello: &Hello) -> Compatibility {
    if hello.protocol < OLDEST_SERVER {
        Compatibility::ServerOutdated
    } else if PROTOCOL < hello.oldest_window {
        Compatibility::WindowOutdated
    } else {
        Compatibility::Fits
    }
}

/// The server build and what runs there, for the version check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub build: crate::build_info::BuildInfo,
    /// The server's [`PROTOCOL`]. Servers from before it count as 0.
    #[serde(default)]
    pub protocol: u32,
    /// The oldest window protocol the server serves.
    #[serde(default)]
    pub oldest_window: u32,
    /// The server's interface settings, for a window without its own yet.
    #[serde(default)]
    pub ui: Option<crate::store::UiSettings>,
    pub profile: PathBuf,
    pub work_in_progress: usize,
    pub executable: Option<PathBuf>,
}

/// A request of a window that the server answers from its stores, files and
/// repositories. Background threads of the window send them too, so they need
/// no controller of the window.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum Call {
    IssueList { project: PathBuf },
    IssueRead { project: PathBuf, id: u64 },
    IssueBoard { project: PathBuf },
    IssueCreate { project: PathBuf, change: crate::issues::Change },
    IssueRemove { project: PathBuf, id: u64 },
    IssueSetBoard { project: PathBuf, board: crate::issues::Board, by_user: bool },
    IssueConfigure { project: PathBuf, enabled: Option<bool>, folder: Option<PathBuf>, by_user: bool },
    IssueSetCategoryExecutors {
        project: PathBuf,
        category: String,
        list: Vec<crate::issues::Executor>,
        by_user: bool,
    },
    Contents { project: PathBuf },
    StorageApprove { project: PathBuf, file: String, hash: String },
    StorageAddNote { project: PathBuf, note: String },
    StorageRemoveNote { project: PathBuf, beginning: String },
    StorageAllow { project: PathBuf, allowed: bool },
    StorageSetMainWritable { project: PathBuf, writable: bool },
    SetupUses { project: PathBuf, name: String },
    /// The canonical form of a folder of the server, if it is one.
    Folder { path: PathBuf },
    /// The folders inside a folder of the server, for a window over SSH that
    /// cannot browse them with a system dialog. An empty path or `~` means the
    /// server's home. Since [`FOLDERS_PROTOCOL`].
    Folders { path: PathBuf },
    /// A path below a workspace, as the diff menu and chat links need it.
    Locate { workspace: PathBuf, path: PathBuf },
    /// The excerpt or picture that a file link in a chat points to.
    FileLink { workspace: PathBuf, git_root: Option<PathBuf>, path: PathBuf, line: Option<usize> },
    /// Up to `limit` bytes from `offset`, and the length of the file.
    ReadFile { path: PathBuf, offset: u64, limit: u64 },
    /// Up to `limit` bytes before `end`, or before the end of the file.
    ReadTail { path: PathBuf, end: Option<u64>, limit: u64 },
    /// Stores bytes from the window's machine on the server and returns where.
    Upload { name: String, #[serde(with = "bytes64")] bytes: Vec<u8> },
    /// The next part of a large upload, added to the file that `Upload` made.
    UploadMore { path: PathBuf, #[serde(with = "bytes64")] bytes: Vec<u8> },
    /// Whether the server starts with the system or when a window connects.
    ServerStartup,
    ChooseServerStartup { system: bool },
    Git { workspace: PathBuf, op: crate::git_panel::RemoteOp },
    /// The usage limits of a connector, read on the server. Slow.
    UsageLimits { agent: AgentId, workspace: PathBuf, again: bool },
    /// A commit message from the chat's agent on the server. Slow.
    SuggestCommit { agent: AgentId, workspace: PathBuf },
    /// Where the server finds a program, as the Connections dialog shows it.
    Resolve { program: String },
    /// A connector check on the server, after a sign-in when asked. Slow.
    /// After a sign-in the server reads the model list of `agent` again;
    /// windows from before the field name none.
    ConnectorCheck {
        command: String,
        args: String,
        env: String,
        sign_in: bool,
        #[serde(default)]
        agent: Option<AgentId>,
    },
    /// Adapter executables the server can run, with versions. Slow.
    ConnectorCandidates { adapter: String, extra: Vec<PathBuf>, managed: Option<PathBuf> },
    Scripts { op: crate::scripts::RemoteOp },
    ChatPermissions { thread: ThreadId },
    SetChatRule { thread: ThreadId, operation: String, rule: crate::store::PermissionRule },
    ApplyChatRules { thread: ThreadId, rules: crate::store::PermissionRules },
    PermissionPresets,
    SavePermissionPresets { presets: crate::store::PermissionPresets },
    /// The model catalog of the server's connectors, read again where stale
    /// with `refresh`. Since [`MODELS_PROTOCOL`].
    Models { refresh: bool },
    /// Reads the model lists of `connectors` on the server again, every list
    /// when empty. Since [`MODELS_PROTOCOL`]; servers of that protocol that
    /// predate `connectors` read every list.
    RefreshModels {
        #[serde(default)]
        connectors: Vec<AgentId>,
    },
}

/// What the Chat Permissions dialog shows about one chat.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatPermissionsView {
    /// The chat's own rules.
    pub rules: crate::store::PermissionRules,
    /// For each operation that a chat can be granted: the rule in force, and
    /// whether the chat may use it without asking.
    pub effective: std::collections::BTreeMap<String, (crate::store::PermissionRule, bool)>,
    pub grants: Vec<crate::api::approvals::ApprovalGrant>,
}

/// The end of a file, as [`Call::ReadTail`] returns it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileTail {
    #[serde(with = "bytes64")]
    pub bytes: Vec<u8>,
    pub start: u64,
    pub len: u64,
}

/// A folder of the server and the folders in it, as [`Call::Folders`]
/// returns them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderListing {
    /// The canonical folder.
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub home: PathBuf,
    /// Names of the folders in it, without hidden ones, sorted.
    pub folders: Vec<String>,
    /// More folders than [`FolderListing::folders`] holds.
    pub more: bool,
}

/// A file of the server, as [`Call::ReadFile`] returns it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileBytes {
    #[serde(with = "bytes64")]
    pub bytes: Vec<u8>,
    pub len: u64,
}

/// The server of this window process. A window has one server, so the parts
/// of the interface that have no controller at hand find it here.
pub struct WindowServer {
    pub calls: Calls,
    /// The server over SSH or in WSL; `None` for the server of this computer.
    pub target: Option<crate::link::ServerTarget>,
    /// A name for the server, for folders of files copied from it.
    pub label: String,
}

static WINDOW_SERVER: std::sync::OnceLock<WindowServer> = std::sync::OnceLock::new();

pub fn set_window_server(server: WindowServer) {
    let _ = WINDOW_SERVER.set(server);
}

#[must_use]
pub fn window_server() -> Option<&'static WindowServer> {
    WINDOW_SERVER.get()
}

/// The calls of this window's server, if this process is a window.
#[must_use]
pub fn window_calls() -> Option<Calls> {
    window_server().map(|server| server.calls.clone())
}

/// Sends [`Call`]s to the server from any thread of the window.
pub trait ServerCalls: Send + Sync {
    fn call(&self, call: &Call) -> Result<serde_json::Value, String>;
}

pub type Calls = std::sync::Arc<dyn ServerCalls>;

/// [`Calls`] inside a store that derives `Debug`.
#[derive(Clone)]
pub struct RemoteCalls(pub Calls);

impl std::fmt::Debug for RemoteCalls {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RemoteCalls")
    }
}

/// Sends `call` and reads the answer as `T`.
impl Call {
    /// Calls that start an agent. The server answers them from a worker and
    /// the window sends them on a connection of their own.
    #[must_use]
    pub fn is_slow(&self) -> bool {
        matches!(
            self,
            Self::UsageLimits { .. }
                | Self::SuggestCommit { .. }
                | Self::ConnectorCheck { .. }
                | Self::ConnectorCandidates { .. }
        )
    }

    /// Whether a request's parameters carry a slow call, read without
    /// decoding the whole call.
    #[must_use]
    pub fn slow_name(params: &serde_json::Value) -> bool {
        matches!(
            params.pointer("/call/call").and_then(serde_json::Value::as_str),
            Some("usage_limits" | "suggest_commit" | "connector_check" | "connector_candidates")
        )
    }
}

pub fn call_as<T: serde::de::DeserializeOwned>(calls: &dyn ServerCalls, call: Call) -> Result<T, String> {
    let value = calls.call(&call)?;
    serde_json::from_value(value).map_err(|error| format!("the server answered something unexpected: {error}"))
}

/// An adapter executable the Connections dialog offers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub path: PathBuf,
    pub version: Option<String>,
    pub managed: bool,
}

/// Adapter executables found for `adapter`, with their versions, on this machine.
#[must_use]
pub fn connector_candidates(adapter: &str, extra: &[PathBuf], managed: Option<&std::path::Path>) -> Vec<Candidate> {
    let managed = managed.and_then(|path| std::fs::canonicalize(path).ok());
    let found = crate::agents::candidates_with(adapter, extra);
    std::thread::scope(|scope| {
        let probes = found
            .into_iter()
            .map(|path| {
                let managed = managed.as_ref();
                scope.spawn(move || Candidate {
                    version: crate::agents::version(&path, std::time::Duration::from_secs(2)),
                    managed: managed.is_some_and(|managed| std::fs::canonicalize(&path).ok().as_ref() == Some(managed)),
                    path,
                })
            })
            .collect::<Vec<_>>();
        probes.into_iter().filter_map(|probe| probe.join().ok()).collect()
    })
}

/// Bytes as base64 text, so pictures and files stay compact in JSON.
pub mod bytes64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

/// Named byte strings, such as the pictures of an issue.
pub mod named_bytes64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(items: &[(String, Vec<u8>)], serializer: S) -> Result<S::Ok, S::Error> {
        items
            .iter()
            .map(|(name, bytes)| (name.as_str(), STANDARD.encode(bytes)))
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Vec<u8>)>, D::Error> {
        Vec::<(String, String)>::deserialize(deserializer)?
            .into_iter()
            .map(|(name, text)| Ok((name, STANDARD.decode(text).map_err(serde::de::Error::custom)?)))
            .collect()
    }
}

/// One controller action of a window, run on the server.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    SetMaxSubagents { limit: usize },
    SkillAdd { name: String, description: String, body: String, enabled: bool },
    SkillEdit { name: String, new_name: Option<String>, description: Option<String>, body: Option<String> },
    SkillSetEnabled { name: String, enabled: bool },
    SkillRemove { name: String },
    Compact { thread: ThreadId },
    RefreshSelectedDiff,
    SetWorkspace { thread: ThreadId, workspace: PathBuf },
    ResolvePermission { id: PermissionId, choice: Option<usize> },
    SetConnectorSignInRequired { agent: AgentId, required: bool },
    DismissConnectionNotice { thread: ThreadId },
    ReportConnectError { thread: ThreadId, error: String },
    CreateThread { agent: AgentId, workspace: PathBuf },
    Select { thread: ThreadId },
    Rename { thread: ThreadId, title: String },
    EditThread { thread: ThreadId, title: String, agent: AgentId, carry_context: bool },
    ClearCliChangeError { thread: ThreadId },
    Connect { thread: ThreadId },
    Fork { parent: ThreadId, title: String, agent: AgentId, anchor: TurnId },
    Delete { thread: ThreadId },
    MoveThread { thread: ThreadId, spot: DropSpot },
    SendWithAttachments {
        thread: ThreadId,
        text: String,
        attachments: Vec<Attachment>,
        child: bool,
        /// Then steer the user's queue into the running turn.
        #[serde(default)]
        steer: bool,
    },
    Send { thread: ThreadId, text: String },
    Stop { thread: ThreadId },
    SendNow { thread: ThreadId, entry: QueueEntryId },
    EditQueue { thread: ThreadId, entry: QueueEntryId, text: String },
    RemoveQueue { thread: ThreadId, entry: QueueEntryId },
    Steer { thread: ThreadId, entry: QueueEntryId },
    /// Since [`STEER_QUEUE_PROTOCOL`].
    SteerQueue { thread: ThreadId },
    /// Interrupts and sends the user's queue, then `text`, as one prompt. Since
    /// [`SEND_ALL_PROTOCOL`].
    SendAll { thread: ThreadId, text: Option<String>, attachments: Vec<Attachment>, child: bool },
    /// The queued message that the window edits. Since [`SEND_ALL_PROTOCOL`].
    HoldQueue { hold: Option<(ThreadId, QueueEntryId)> },
    ToggleImportSelection { index: usize },
    ToggleAllImportSelection,
    ImportSelected,
    StartManagedInstall { agent: AgentId },
    CancelManagedInstall { agent: AgentId },
    Configure { thread: ThreadId, option: String, selection: ConfigSelection, user: bool },
    RefreshDiff { thread: ThreadId },
    NoteWorkspaceChange { thread: ThreadId },
    ExpectOutsideChanges,
    ShowDiff { thread: Option<ThreadId> },
    CheckWorktrees,
    DownloadAdapterUpdate { agent: AgentId },
    DownloadAdapterUpdates,
    DismissAdapterUpdates,
    CancelAdapterUpdates,
    RefreshAdapterUpdates,
    StopJobs { thread: ThreadId },
    CreateConnector { template: String, name: String },
    UpsertAgentSetting { setting: AgentSetting },
    RemoveConnector { agent: AgentId },
    DismissWorkspaceProblem,
    RelocateWorkspace { workspace: PathBuf },
    StartImport { agent: AgentId, workspace: Option<PathBuf> },
    ImportMore,
    SelectImport { index: usize },
    CloseImport,
    ApprovalDecide { id: String, scope: String, approve: bool },
    ApprovalRevoke { id: String },
    /// A background run on the server; terminal runs open on the window's machine.
    RunScript {
        workspace: PathBuf,
        entry: crate::scripts::ScopedScript,
        #[serde(default)]
        values: crate::script_fields::FieldValues,
    },
    StopScriptRun { id: String },
    DismissScriptFailure { id: String },
    SetUiSettings {
        settings: crate::store::UiSettings,
        /// The fields that the window changed; the server keeps its own values
        /// of the others. Without them, as from older windows, all are taken.
        #[serde(default)]
        keys: Option<Vec<String>>,
    },
    SetVoiceSettings { settings: crate::voice::VoiceSettings },
    ReplaceSettings { scope: crate::app::SettingsScope, settings: crate::store::ScopedSettings },
    SetProjectGitSettings { workspace: PathBuf, settings: crate::store::GitSettings },
    RemoveAliases { project: PathBuf, names: Vec<String> },
    RefreshAliases,
    SaveMcp { id: Option<String>, input: crate::mcp::connections::ConnectionInput },
    RemoveMcp { id: String },
    AssignMcp { thread: ThreadId, id: String, enabled: bool },
    ApplyMcp { thread: ThreadId },
    SaveSetup { project: PathBuf, setup: crate::app::Setup, old: String },
    RemoveSetup { project: PathBuf, name: String },
    RemoveWorktree { project: PathBuf, name: String, accepted: Option<String> },
    CleanWorktrees { project: PathBuf, days: u64, remove: bool },
    ChangeIssueForUser { project: PathBuf, id: u64, change: crate::issues::Change },
    ReplyForUser {
        project: PathBuf,
        id: u64,
        entry: crate::issues::Entry,
        ask: bool,
        #[serde(with = "named_bytes64")]
        files: Vec<(String, Vec<u8>)>,
    },
    /// The window shows this chat, so the server reads its folder's changes.
    WatchDiff { thread: ThreadId },
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// Every type of this file that serde writes or reads, with its serde
    /// attributes, without comments and spaces: what crosses the wire.
    fn wire_types() -> String {
        let mut found = String::new();
        let (mut wired, mut depth, mut inside) = (false, 0i32, false);
        for line in include_str!("desktop_sync.rs").lines() {
            let code = line.split("//").next().unwrap_or("").trim();
            if code.starts_with("mod tests") {
                break;
            }
            if !inside {
                if code.starts_with("#[derive(") {
                    wired |= code.contains("Serialize") || code.contains("Deserialize");
                } else if wired && code.starts_with("#[serde") {
                    found.push_str(code);
                } else if wired && (code.contains("struct ") || code.contains("enum ")) {
                    inside = true;
                } else if !code.starts_with('#') && !code.is_empty() {
                    wired = false;
                }
            }
            if inside {
                found.push_str(&code.replace(' ', ""));
                depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
                if depth == 0 && (code.ends_with('}') || code.ends_with(';')) {
                    found.push('\n');
                    (wired, inside) = (false, false);
                }
            }
        }
        found
    }

    #[test]
    fn only_the_protocol_decides_whether_a_window_and_a_server_fit() {
        let hello = |protocol, oldest_window| Hello {
            build: crate::build_info::BuildInfo { commit: "another build".into(), ..crate::build_info::BuildInfo::current() },
            protocol,
            oldest_window,
            ui: None,
            profile: PathBuf::new(),
            work_in_progress: 0,
            executable: None,
        };
        assert_eq!(compatibility(&hello(PROTOCOL, OLDEST_WINDOW)), Compatibility::Fits, "another build fits");
        assert_eq!(compatibility(&hello(0, 0)), Compatibility::ServerOutdated, "a server from before the field");
        assert_eq!(compatibility(&hello(PROTOCOL + 1, PROTOCOL)), Compatibility::Fits, "a newer server that serves us");
        assert_eq!(compatibility(&hello(PROTOCOL + 2, PROTOCOL + 1)), Compatibility::WindowOutdated);
        let old: Hello = serde_json::from_value(serde_json::json!({
            "build": crate::build_info::BuildInfo::current(), "profile": "/p", "work_in_progress": 0, "executable": null
        }))
        .unwrap();
        assert_eq!(old.protocol, 0);
    }

    /// The connectors that a sign-in and a refresh name are new fields, so
    /// windows and servers of protocol 3 from before them still understand
    /// each other.
    #[test]
    fn named_connectors_of_a_refresh_or_sign_in_fit_protocol_three() {
        #[derive(Deserialize)]
        #[serde(tag = "call", rename_all = "snake_case")]
        enum Before {
            ConnectorCheck { sign_in: bool },
            RefreshModels,
        }
        let agent = Some(AgentId::Codex);
        let check = Call::ConnectorCheck { command: "c".into(), args: String::new(), env: String::new(), sign_in: true, agent };
        let check = serde_json::to_value(check).unwrap();
        assert!(matches!(serde_json::from_value(check).unwrap(), Before::ConnectorCheck { sign_in: true }));
        let refresh = serde_json::to_value(Call::RefreshModels { connectors: vec![AgentId::Codex] }).unwrap();
        assert!(matches!(serde_json::from_value(refresh).unwrap(), Before::RefreshModels));

        let check = serde_json::json!({ "call": "connector_check", "command": "c", "args": "", "env": "", "sign_in": true });
        assert!(matches!(serde_json::from_value(check).unwrap(), Call::ConnectorCheck { agent: None, .. }));
        let refresh = serde_json::json!({ "call": "refresh_models" });
        let Call::RefreshModels { connectors } = serde_json::from_value(refresh).unwrap() else { panic!() };
        assert!(connectors.is_empty());
    }

    /// Newest first is a new field on each side, so a window and a server of
    /// which one is older send and read the transcript from the first message.
    #[test]
    fn newest_first_is_left_out_between_builds_that_do_not_know_it() {
        let request: SyncRequest = serde_json::from_value(serde_json::json!({ "open": [] })).unwrap();
        assert!(!request.newest_first);
        let old = serde_json::json!({ "thread": 1, "from": 0, "messages": [], "len": 0, "complete": true });
        let delta: TranscriptDelta = serde_json::from_value(old).unwrap();
        assert_eq!(delta.part, None);
        assert!(!serde_json::to_value(delta).unwrap().as_object().unwrap().contains_key("part"));
    }

    #[test]
    fn the_window_protocol_changes_only_on_purpose() {
        let types = wire_types();
        assert!(types.contains("pubenumCall{") && types.contains("pubstructHello{"), "{types}");
        let fingerprint = format!("{:x}", Sha256::digest(&types));
        assert_eq!(
            (PROTOCOL, &fingerprint[..16]),
            (8, "5806696c9571fc7e"),
            "What windows and servers send each other changed. If an older window or server cannot \
             read the change, raise PROTOCOL, and OLDEST_SERVER or OLDEST_WINDOW when this build \
             cannot read the older side. Then write the new pair here."
        );
    }
}
