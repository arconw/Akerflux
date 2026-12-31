//! Headless composition of chat state, ACP segment workers and local storage.
//!
//! Commands mutate the domain synchronously and turn [`TurnEffect`] values into
//! work on per-segment worker threads. Worker events are applied on the caller's
//! thread by [`Controller::poll`], so a Slint bridge can refresh its models in
//! one place. Stale workers, stale tickets and mismatched sessions are dropped.

mod activity;
mod alias_hints;
mod aliases;
mod child_git;
mod child_processes;
mod child_updates;
mod compaction;
mod connection;
mod connectors;
mod diff_view;
mod idle;
mod import;
mod interrupted;
mod mcp_connections;
mod import_batch;
mod adapter_updates;
mod arrange;
mod issues;
mod jobs;
mod limit_subscriptions;
mod main_subscriptions;
mod managed_agents;
mod notices;
mod persistence;
mod project_settings;
pub(crate) use project_settings::SettingsScope;
mod prompt;
mod remote;
mod remote_calls;
mod session_config;
mod skill_parts;
mod steer_run;
mod storage;
mod threads;
mod updates;
mod worker;
mod workspace;
mod worktrees;
pub(crate) use storage::{ChildPlace, Setup};

#[cfg(test)]
mod deletion_tests;
#[cfg(test)]
mod session_identity_tests;
#[cfg(test)]
mod tests;

use connection::{ExistingSession, SetupError, StartMode, WorkerSetup};
use worker::{commands_hint_for, worker_main};
use workspace::workspace_missing_message;

use super::handoff::{self, HandoffPrompt};
use super::opencode_sessions::SessionServer;
use crate::acp::wire::{
    AvailableCommandsUpdate, ConfigOptionUpdate, ContentBlock,
    CurrentModeUpdate, ImageContent, LegacySessionModelState, ResourceLink, SessionConfigKind,
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigOptionValue,
    SessionConfigSelectOptions, SessionModeState, UsageUpdate,
};
use crate::acp::{
    self, ClientRequest, CloseReason, Connection, Event, Launch, LoadSessionResponse,
    PermissionOption, RequestId, ResumeSessionResponse, RpcError, SessionId, SessionInfo,
    SessionNotification, SessionUpdate, StopReason,
};
use crate::agents::{self, AgentId, LaunchError};
use crate::desktop_sync::Command;
use crate::api::approvals::{
    AdapterPermissionBinding, AdapterPermissionChoice, AdapterPermissionDecision, ApprovalError,
    ApprovalGrant, ApprovalRequest, NATIVE_PERMISSION_CAPABILITY,
};
use crate::domain::attachment::{PromptPart, prompt_parts};
use crate::script_fields::{FieldValues, Shell, fill, quote};
use crate::domain::{
    Attachment, AttachmentContent, ChatState, Delivery, FinishOutcome, HistoryEntry,
    HostPromptOutcome, IdGenerator, Message, MessageKind, MessageOrigin, PeerDirection,
    PeerMessage, PeerNotice, PeerStatus, QueueEntryId, Screenshot, SegmentId, SendNowOutcome,
    SendOutcome, StopOutcome, StoppedBy, Thread, ThreadId, ThreadStatus, ToolStatus, ToolUpdate,
    TurnEffect, TurnOutcome, TurnTicket,
};
pub use adapter_updates::{
    AdapterUpdate, AdapterUpdateView, CheckState, UpdatePhase, UpdateState,
};
use crate::managed::{
    self, InstallError, ManagedCheckStatus, ManagedInstall, ManagedSettings, ManagedStatus, Phase,
    Plan,
};
use crate::skills::{Skill, SkillError, SkillsSettings};
use crate::store::{
    AgentMode, AgentSetting, AgentSettings, PersistedState, PolicySettings, Store, UiSettings,
};
use crate::voice::{VoiceRoots, VoiceSettings};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const IMPORT_TIMEOUT: Duration = Duration::from_secs(30);
const EVENT_POLL: Duration = Duration::from_millis(20);
const MAX_WORKER_EVENTS_PER_POLL: usize = 256;
const WORKER_EVENT_BUDGET: Duration = Duration::from_millis(6);
/// How long an adapter-initiated turn may stay quiet before it is completed.
const AGENT_TURN_IDLE: Duration = Duration::from_secs(4);
/// Tail updates from a just-finished prompt are not treated as a new turn.
const TURN_TAIL_GRACE: Duration = Duration::from_millis(100);
/// A cancelled or failed prompt can keep streaming while the adapter settles;
/// ticketless updates must stay quiet for longer before they open a new turn.
const SETTLED_TURN_TAIL_GRACE: Duration = Duration::from_secs(1);

/// Builds the launch configuration for a stable agent identity. Tests inject a
/// fixture; the application uses the production discovery helpers.
pub type LaunchProvider = Arc<dyn Fn(AgentId) -> Result<Launch, LaunchError> + Send + Sync>;

/// A stable identity for one outstanding permission request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PermissionId(u64);

impl PermissionId {
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The data the owning chat needs to display a permission request.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionView {
    pub id: PermissionId,
    pub thread: ThreadId,
    pub title: String,
    pub options: Vec<String>,
    pub request_id: Option<String>,
}

/// Why a send was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendRejection {
    Rejected,
    MissingConnector,
    ScreenshotUnavailable(&'static str),
    /// A peer admission could not be committed. The state was rolled back.
    StoreFailed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerSendResult {
    pub status: &'static str,
    pub queue_entry: Option<QueueEntryId>,
    pub peer_message_id: String,
    pub replaced: Vec<QueueEntryId>,
}

/// How a parent wants its message to a child delivered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChildSendOptions {
    /// Drop the parent's own messages that still wait in the child's queue.
    pub replace: bool,
    pub delivery: Delivery,
}

/// How a message from a parent chat was accepted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChildSendResult {
    /// The queue entry when the prompt waits behind other work.
    pub queue_entry: Option<QueueEntryId>,
    /// The queued message is on its way into the running turn.
    pub steering: bool,
    pub replaced: Vec<QueueEntryId>,
}

impl std::fmt::Display for SendRejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected => formatter.write_str("The thread cannot accept a prompt now"),
            Self::MissingConnector => LaunchError::MissingConnector.fmt(formatter),
            Self::ScreenshotUnavailable(message) => formatter.write_str(message),
            Self::StoreFailed(message) => formatter.write_str(message),
        }
    }
}

/// One selectable value in an adapter-advertised session config option.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigChoice {
    pub value: String,
    pub label: String,
    pub group: String,
}

/// The current control shape of a session config option.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ConfigControl {
    Select {
        current: String,
        choices: Vec<ConfigChoice>,
    },
    Boolean {
        current: bool,
    },
}

/// A normalized `configOptions` entry, including its stable adapter IDs.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub category: String,
    /// True for the pre-configOptions `modes` field, submitted via `session/set_mode`.
    pub legacy_mode: bool,
    /// True for the pre-configOptions `models` field, submitted via `session/set_model`.
    pub legacy_model: bool,
    pub control: ConfigControl,
}

/// Reported context usage. Absent until the adapter sends `usage_update`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContextUsage {
    pub used: u64,
    pub size: u64,
}

/// All live configuration state for one chat, preserved while switching chats.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionConfigState {
    pub options: Vec<ConfigOption>,
    pub usage: Option<ContextUsage>,
}

/// One finished turn offered as a fork anchor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkAnchor {
    pub id: crate::domain::TurnId,
    pub label: String,
}

pub use arrange::{DropSpot, MovePlan};
pub(crate) use child_processes::StartedProcess;
pub(crate) use idle::{Process, processes};
pub(crate) use jobs::wait_text;
pub(crate) use threads::READ_ACTIONS;
pub use import_batch::{ImportBatchOutcome, ImportRowMark};
pub use remote::{CommandReply, LinkEvent, MirrorCache, RemoteLink};
pub(crate) use remote::ServerSettings;
pub(crate) use import_batch::ImportConnection;

/// One session reported by an adapter for the sidebar import flow.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportSession {
    pub agent: AgentId,
    pub session_id: String,
    pub workspace: PathBuf,
    pub title: Option<String>,
    pub updated_at: Option<String>,
}

fn activity_date(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|date| date.to_utc())
}

impl ImportSession {
    /// The adapter title, or a stable fallback that still names the agent.
    #[must_use]
    pub fn display_title(&self) -> String {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map_or_else(
                || format!("{} session", self.agent.display_name()),
                ToOwned::to_owned,
            )
    }
}

/// The import picker's observable state. Listing and pagination run off the UI
/// thread; the controller only exposes the latest generation's results.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportState {
    pub agent: Option<AgentId>,
    pub listing_id: Option<String>,
    pub sessions: Vec<ImportSession>,
    pub next_cursor: Option<String>,
    pub error: Option<String>,
    pub loading: bool,
    pub unsupported: bool,
}

impl ImportState {
    #[must_use]
    pub fn status(&self) -> &'static str {
        if self.unsupported {
            "unsupported"
        } else if self.error.is_some() {
            "error"
        } else if self.loading {
            if self.sessions.is_empty() {
                "loading"
            } else {
                "loading-more"
            }
        } else if self.sessions.is_empty() {
            "empty"
        } else {
            "ready"
        }
    }

    #[must_use]
    pub fn can_load_more(&self) -> bool {
        !self.loading && self.next_cursor.is_some()
    }
}

/// The latest workspace diff and whether a newer request is in flight.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiffSnapshot {
    pub branch: String,
    pub files: Vec<crate::git_diff::DiffFile>,
    pub error: Option<String>,
    pub truncated: bool,
    pub loading: bool,
    /// Increments only when a new snapshot is applied, so a view can keep its
    /// expansion state while an explicit refresh is loading.
    pub revision: u64,
    /// Only the file names are loaded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub summary_only: bool,
    /// When the shown state was read. `None` until a read is applied.
    #[serde(skip)]
    pub read_at: Option<chrono::DateTime<chrono::Local>>,
}

/// Adapter commands relevant to the chat controls.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionCommands {
    compact: Option<String>,
    skills: Vec<String>,
}

struct CompactRun {
    ticket: TurnTicket,
    adapter_id: Option<String>,
    started: bool,
    confirmed: bool,
    cancelled: bool,
    error: Option<String>,
}

struct AgentTurnWatch {
    ticket: TurnTicket,
    last_update: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiffRequest {
    generation: u64,
    contents: bool,
}

struct DiffEvent {
    folder: PathBuf,
    request: DiffRequest,
    result: crate::git_diff::WorkspaceDiff,
}

/// A user choice submitted through [`Controller::configure`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ConfigSelection {
    Value(String),
    Boolean(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigChangeOrigin {
    User,
    Cli,
}

#[derive(Clone)]
struct PendingConfigEdit {
    option_id: String,
    submitted: ConfigControl,
    /// Confirmed value at submission, used when a notification echoes the edit.
    previous: ConfigControl,
    origin: ConfigChangeOrigin,
    /// Notification epoch at submission time. A later sequence-less legacy
    /// notification answers the request instead of its empty response.
    notification_epoch: u64,
}

struct PendingCliChange {
    segment: SegmentId,
    agent: AgentId,
    carry_context: bool,
    title: Option<String>,
}

/// Per-option reconciliation state. `latest_requested` orders submissions,
/// `latest_applied` orders authoritative responses, `notification_epoch` marks
/// sequence-less notifications that answer a pending request, and
/// `authoritative` is the last adapter-confirmed control used for rollback.
#[derive(Clone, Debug, Default)]
struct ConfigOptionTracking {
    latest_requested: u64,
    latest_applied: u64,
    notification_epoch: u64,
    authoritative: Option<ConfigControl>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PermissionDecision {
    Selected(String),
    Cancelled,
}

enum ImportCommand {
    Next,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImportCallerKey {
    pub thread: ThreadId,
    pub credential: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImportOwner {
    Owner,
    Chat(ImportCallerKey),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImportSessionKey {
    pub agent: AgentId,
    pub session_id: String,
    pub workspace: PathBuf,
}

impl From<&ImportSession> for ImportSessionKey {
    fn from(session: &ImportSession) -> Self {
        Self {
            agent: session.agent,
            session_id: session.session_id.clone(),
            workspace: session.workspace.clone(),
        }
    }
}

#[derive(Default)]
struct ImportIndexView {
    issued: Vec<ImportSessionKey>,
    retired: bool,
}

struct ChatImportListing {
    state: ImportState,
    worker: Option<ImportHandle>,
    view: ImportIndexView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImportListingError {
    Changed,
    NotFound,
    Invalid(String),
    Failed(String),
}

#[derive(Clone, Copy)]
enum ImportPaging {
    Manual,
    Bounded { max_pages: usize, timeout: Duration },
}

enum ImportEventKind {
    Page {
        sessions: Vec<ImportSession>,
        next_cursor: Option<String>,
        loading: bool,
    },
    Problem {
        message: String,
        unsupported: bool,
    },
}

struct ImportEvent {
    owner: ImportOwner,
    generation: u64,
    kind: ImportEventKind,
}

struct ImportHandle {
    generation: u64,
    agent: AgentId,
    paging: ImportPaging,
    tx: Sender<ImportCommand>,
}

struct ManagedJob {
    job: u64,
    cancel: Arc<AtomicBool>,
    status: ManagedStatus,
    join: Option<JoinHandle<()>>,
    /// The package an approved update replaces.
    replaces: Option<ManagedInstall>,
}

struct ManagedOutcome {
    install: ManagedInstall,
    check: ManagedCheckStatus,
}

enum ManagedEventKind {
    Progress {
        state: String,
        progress: i32,
        detail: String,
    },
    Finished {
        result: Box<Result<ManagedOutcome, InstallError>>,
    },
}

struct ManagedEvent {
    agent: AgentId,
    job: u64,
    kind: ManagedEventKind,
}

#[derive(Clone)]
struct PromptMessage {
    text: String,
    sender_note: Option<String>,
    screenshots: Vec<Screenshot>,
    attachments: Vec<Attachment>,
}

#[derive(Clone)]
struct WorkerPrompt {
    ticket: TurnTicket,
    text: String,
    screenshots: Vec<Screenshot>,
    attachments: Vec<Attachment>,
    /// Tells the agent that `text` is not from the user.
    sender_note: Option<String>,
    /// Further messages that go with this prompt.
    more: Vec<PromptMessage>,
    handoff: Option<HandoffPrompt>,
    skills_hint: Option<String>,
    mcp_hint: Option<String>,
    alias_hint: Option<String>,
    git_hint: String,
}

#[derive(Clone, Copy)]
enum SteerTarget {
    Queue(QueueEntryId),
    AliasHint,
}

struct WorkerSteer {
    ticket: TurnTicket,
    target: SteerTarget,
    text: String,
    screenshots: Vec<Screenshot>,
    attachments: Vec<Attachment>,
    sender_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SteerResult {
    Injected,
    PromptRequired,
    NotSent,
    Uncertain(String),
}

enum WorkerCommand {
    Prompt(WorkerPrompt),
    Steer(WorkerSteer),
    Cancel,
    Permission {
        local_id: u64,
        decision: PermissionDecision,
    },
    SetConfig {
        seq: u64,
        option_id: String,
        value: SessionConfigOptionValue,
    },
    SetMode {
        seq: u64,
        option_id: String,
        mode_id: String,
    },
    SetModel {
        seq: u64,
        option_id: String,
        model_id: String,
    },
    SetTitle {
        title: String,
    },
    ReadTitle {
        workspace: PathBuf,
    },
    Shutdown,
}

enum WorkerEventKind {
    Ready {
        session: SessionId,
        config_options: Vec<SessionConfigOption>,
        modes: Option<SessionModeState>,
        models: Option<LegacySessionModelState>,
        replay: Vec<SessionNotification>,
        supports_images: bool,
        supports_steering: bool,
        pid: u32,
        reopenable: bool,
    },
    PromptStarted {
        ticket: TurnTicket,
        alias_hint: bool,
    },
    SteerFinished {
        ticket: TurnTicket,
        target: SteerTarget,
        session: SessionId,
        result: SteerResult,
    },
    Update {
        session: SessionId,
        ticket: Option<TurnTicket>,
        update: Box<SessionUpdate>,
    },
    ListedTitle {
        session: SessionId,
        title: String,
    },
    Permission {
        session: SessionId,
        ticket: Option<TurnTicket>,
        local_id: u64,
        title: String,
        needs_user_input: bool,
        options: Vec<AdapterPermissionChoice>,
    },
    PromptFinished {
        ticket: TurnTicket,
        result: Result<StopReason, String>,
    },
    Notice {
        message: String,
    },
    LegacyModelUpdate {
        session: SessionId,
        model_id: String,
    },
    Closed {
        reason: CloseReason,
        sign_in_required: bool,
    },
    ConfigResult {
        seq: u64,
        option_id: String,
        result: Result<Option<Vec<SessionConfigOption>>, String>,
    },
    SetupFailed {
        ticket: Option<TurnTicket>,
        error: SetupError,
    },
}

struct WorkerEvent {
    worker: u64,
    segment: SegmentId,
    generation: u64,
    kind: WorkerEventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuntimeState {
    Alive,
    Failed,
    Disconnected,
}

/// Whether a reconnect request reopened a session or found it already live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectOutcome {
    AlreadyConnected,
    Reopening,
}

/// What the user can relocate after a workspace folder disappeared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WorkspaceTarget {
    Thread(ThreadId),
    Import { index: usize, agent_created: bool },
}

/// A missing workspace that the user can replace before the next attempt. A
/// bound session keeps its cached transcript; only the working directory moves.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceProblem {
    pub target: WorkspaceTarget,
    pub path: PathBuf,
    pub message: String,
}

struct WorkerHandle {
    worker: u64,
    tx: Sender<WorkerCommand>,
    stop: Arc<AtomicBool>,
    state: RuntimeState,
    // A live worker can queue commands before its session is ready.
    setting_up: bool,
    supports_images: bool,
    supports_steering: bool,
    join: Option<JoinHandle<()>>,
    /// The adapter process, and whether it can open the same session again.
    pid: u32,
    reopenable: bool,
    last_active: Instant,
}

struct PendingPermission {
    view: PermissionView,
    segment: SegmentId,
    ticket: TurnTicket,
    option_ids: Vec<String>,
    local_id: u64,
    request_id: Option<String>,
    tx: Sender<WorkerCommand>,
}

struct BackgroundSave {
    revision: u64,
    task: Option<JoinHandle<Result<(), crate::store::StoreError>>>,
}

impl Drop for BackgroundSave {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

#[derive(Default)]
struct TranscriptRevisions {
    latest: u64,
    rows: HashMap<crate::domain::MessageId, u64>,
}

/// Suppresses ticketless adapter updates until a finished prompt's tail has
/// been quiet for long enough to treat new output as adapter-initiated work.
struct AgentTurnTail {
    quiet_since: Instant,
    grace: Duration,
}

impl AgentTurnTail {
    fn new(grace: Duration) -> Self {
        Self {
            quiet_since: Instant::now(),
            grace,
        }
    }

    fn is_quiet(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.quiet_since) >= self.grace
    }
}

/// The application-facing chat controller.
pub struct Controller {
    chat: ChatState,
    store: Option<Store>,
    background_save: Option<BackgroundSave>,
    ui: UiSettings,
    voice: VoiceSettings,
    voice_root: Option<PathBuf>,
    voice_key_root: Option<PathBuf>,
    agents: AgentSettings,
    policy: PolicySettings,
    skills: SkillsSettings,
    project_settings: Result<crate::store::ProjectSettings, String>,
    launch: LaunchProvider,
    limits: Arc<crate::limits::Cache>,
    models: Arc<crate::model_catalog::ModelCatalog>,
    launch_settings: Option<Arc<Mutex<AgentSettings>>>,
    launch_env_defaults: Vec<(OsString, OsString)>,
    launch_env: HashMap<AgentId, Vec<(OsString, OsString)>>,
    issues: crate::issues::IssueStore,
    issues_revision: u64,
    /// Changes of the project storage that windows asked for.
    storage_revision: u64,
    /// Interface settings that the API changed last, by number, so windows
    /// take those and keep their own layout otherwise.
    ui_api: (u64, Vec<String>),
    /// The chat that the API asked windows to show last, by number.
    show_request: (u64, Option<ThreadId>),
    /// What the user did to issues, until the chats can be woken.
    issue_news: Vec<(ThreadId, String)>,
    issue_subscriptions: BTreeMap<ThreadId, crate::store::IssueSubscription>,
    limit_subscriptions: limit_subscriptions::Watch,
    main_subscriptions: crate::store::MainSubscriptions,
    main_watch: main_subscriptions::Watch,
    aliases: aliases::SharedAliases,
    alias_hints: alias_hints::AliasHints,
    storage: crate::project_storage::ProjectStorage,
    worktrees: worktrees::SharedWorktrees,
    jobs: crate::jobs::JobQueue,
    job_reports: jobs::JobReports,
    interrupted: interrupted::InterruptedWork,
    parent_grants: Option<crate::api::grants::ParentGrants>,
    approval_store: Option<crate::api::approvals::ApprovalStore>,
    /// Chats whose rules from the older grant store limit transcript reads.
    limited_readers: HashSet<ThreadId>,
    mcp_servers: Vec<crate::acp::wire::McpServer>,
    applied_mcp: HashMap<ThreadId, Vec<crate::acp::wire::McpServer>>,
    mcp_revision: u64,
    workers: HashMap<SegmentId, WorkerHandle>,
    worker_idle: Duration,
    next_idle_check: Instant,
    /// Segments whose adapter was stopped for being idle.
    released: HashSet<SegmentId>,
    events_tx: Sender<WorkerEvent>,
    events_rx: Receiver<WorkerEvent>,
    imports_tx: Sender<ImportEvent>,
    imports_rx: Receiver<ImportEvent>,
    import: ImportState,
    import_worker: Option<ImportHandle>,
    import_view: ImportIndexView,
    import_batch: import_batch::ImportBatch,
    chat_imports: HashMap<ImportCallerKey, ChatImportListing>,
    observed_imports: HashMap<ImportSessionKey, ImportSession>,
    observed_import_order: VecDeque<ImportSessionKey>,
    approval_pinned_imports: HashSet<ImportSessionKey>,
    next_import: u64,
    managed: ManagedSettings,
    managed_root: Option<PathBuf>,
    managed_jobs: HashMap<AgentId, ManagedJob>,
    managed_tx: Sender<ManagedEvent>,
    managed_rx: Receiver<ManagedEvent>,
    next_managed: u64,
    updates: adapter_updates::AdapterUpdates,
    permissions: Vec<PendingPermission>,
    resolved_permissions: HashSet<(ThreadId, PermissionId)>,
    pending_cli: HashMap<ThreadId, PendingCliChange>,
    cli_errors: HashMap<ThreadId, String>,
    connection_notices: HashMap<ThreadId, notices::ConnectionNotice>,
    connectors_needing_sign_in: HashSet<AgentId>,
    notice_view: notices::NoticeView,
    workspace_problem: Option<WorkspaceProblem>,
    handoff_dir: Option<PathBuf>,
    configs: HashMap<ThreadId, SessionConfigState>,
    config_seq: HashMap<ThreadId, u64>,
    config_tracking: HashMap<ThreadId, HashMap<String, ConfigOptionTracking>>,
    pending_config: HashMap<(ThreadId, u64), PendingConfigEdit>,
    commands: HashMap<(ThreadId, SegmentId), SessionCommands>,
    compactions: HashMap<ThreadId, CompactRun>,
    steer_runs: HashMap<ThreadId, steer_run::SteerRun>,
    /// The queued message that each window edits, by the window of a server.
    queue_holds: HashMap<Option<u64>, (ThreadId, QueueEntryId)>,
    reported_compactions: HashMap<(SegmentId, u64, String), compaction::ReportedCompaction>,
    activities: activity::Activities,
    agent_turns: HashMap<ThreadId, AgentTurnWatch>,
    stop_issuers: HashMap<ThreadId, ThreadId>,
    /// Marks the processes of this controller's subagents.
    process_token: u64,
    /// When each connected adapter first reported a tool call.
    first_tools: HashMap<SegmentId, Instant>,
    /// Processes of each stopped subagent already noted in its transcript.
    stopped_processes: HashMap<ThreadId, Vec<child_processes::StartedProcess>>,
    /// Finished child turns that their parents have not heard of yet.
    child_updates: child_updates::ChildUpdates,
    child_git: child_git::ChildGit,
    processes_tx: Sender<child_processes::ProcessesLeft>,
    processes_rx: Receiver<child_processes::ProcessesLeft>,
    agent_turn_tails: HashMap<ThreadId, AgentTurnTail>,
    agent_turn_idle: Duration,
    /// Diffs by canonical workspace folder, shared by the chats of a folder.
    diffs: HashMap<PathBuf, DiffSnapshot>,
    /// The folder each chat's diff was opened for.
    diff_folders: HashMap<ThreadId, PathBuf>,
    /// The folder of the chat selected last.
    open_diff: Option<PathBuf>,
    /// Something Akerflux does not track may have changed files since the read.
    diff_outside_changes: bool,
    diff_view: diff_view::DiffView,
    /// More chats whose diff contents windows of this server show.
    diff_extra: Vec<ThreadId>,
    diff_requests: HashMap<PathBuf, DiffRequest>,
    transcript_revisions: HashMap<ThreadId, TranscriptRevisions>,
    transcript_revision_seq: u64,
    diff_tx: Sender<DiffEvent>,
    diff_rx: Receiver<DiffEvent>,
    next_diff: u64,
    next_permission: u64,
    next_worker: u64,
    revision: u64,
    dirty: bool,
    startup_error: Option<String>,
    desktop_scripts: bool,
    skill_parts: skill_parts::SkillParts,
    script_runs: crate::script_runs::ScriptRuns,
    script_failures: std::collections::VecDeque<String>,
    script_revision: u64,
    /// Set in a window: the server owns the state, this is its replica.
    remote: Option<Box<remote::Remote>>,
}

impl Controller {
    /// Loads persisted state and starts from an empty store when none exists.
    /// Unreadable data is surfaced without being overwritten by automatic saves.
    #[must_use]
    pub fn load(store: Option<Store>, launch: LaunchProvider) -> Self {
        let (state, error) = Self::load_state(store.as_ref());
        Self::new(store, state, error, launch)
    }

    fn load_state(store: Option<&Store>) -> (PersistedState, Option<String>) {
        match store {
            Some(store) => {
                let (state, error) = store.load_recovering();
                (state, error.map(|error| error.to_string()))
            }
            None => (PersistedState::empty(UiSettings::default()), None),
        }
    }

    /// Builds a controller from already loaded state. `startup_error` disables
    /// automatic saving so an unreadable store is not replaced.
    #[must_use]
    pub fn new(
        store: Option<Store>,
        mut state: PersistedState,
        startup_error: Option<String>,
        launch: LaunchProvider,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let (imports_tx, imports_rx) = mpsc::channel();
        let (diff_tx, diff_rx) = mpsc::channel();
        let (managed_tx, managed_rx) = mpsc::channel();
        let (processes_tx, processes_rx) = mpsc::channel();
        let ui = state.ui.clone();
        // Machine files such as the model catalog live beside the state.
        let models_dir = store.as_ref().and_then(|store| store.path().parent().map(Path::to_path_buf));
        state.restore_legacy_connectors();
        let agents = state.agents.clone();
        let managed = state.managed.clone();
        let voice = state.voice.clone();
        let policy = state.policy.clone();
        let skills = state.skills.clone();
        let project_settings = store.as_ref().and_then(Store::profile_dir)
            .map(crate::store::ProjectSettings::load).unwrap_or_else(|| Ok(Default::default()));
        let managed_root = store
            .as_ref()
            .and_then(|store| store.path().parent())
            .map(|directory| directory.join("managed"));
        let voice_root = store
            .as_ref()
            .and_then(|store| store.path().parent())
            .map(|directory| directory.join("managed").join("voice"));
        let voice_key_root = store
            .as_ref()
            .and_then(|store| store.path().parent())
            .map(|directory| directory.join("voice-keys"));
        for thread in &mut state.threads {
            updates::normalize_legacy_setup_warnings(&mut thread.messages);
            let Some(handoff) = thread.handoff.as_mut() else {
                continue;
            };
            if let Some(file) = handoff.file.take() {
                handoff::remove(&file);
            }
            if !handoff.pending {
                handoff.pending = true;
                handoff.attempted = true;
                handoff.error.get_or_insert_with(|| {
                    "The previous context delivery outcome is unknown; it will be retried."
                        .to_owned()
                });
            }
        }
        let issue_subscriptions = std::mem::take(&mut state.issue_subscriptions);
        let limit_subscriptions = limit_subscriptions::Watch::new(std::mem::take(&mut state.limit_subscriptions));
        let main_subscriptions = std::mem::take(&mut state.main_subscriptions);
        Self {
            chat: state.into_chat(),
            store,
            background_save: None,
            ui,
            voice,
            voice_root,
            voice_key_root,
            agents,
            policy,
            skills,
            project_settings,
            launch,
            limits: Arc::default(),
            models: Arc::new(crate::model_catalog::ModelCatalog::open(models_dir.as_deref())),
            launch_settings: None,
            launch_env_defaults: Vec::new(),
            launch_env: HashMap::new(),
            issues: Default::default(),
            issues_revision: 0,
            storage_revision: 0,
            ui_api: (0, Vec::new()),
            show_request: (0, None),
            issue_news: Vec::new(),
            issue_subscriptions,
            limit_subscriptions,
            main_subscriptions,
            main_watch: main_subscriptions::Watch::default(),
            aliases: aliases::SharedAliases::default(),
            alias_hints: alias_hints::AliasHints::default(),
            storage: Default::default(),
            worktrees: Default::default(),
            jobs: crate::jobs::JobQueue::default(),
            job_reports: jobs::JobReports::default(),
            interrupted: interrupted::InterruptedWork::default(),
            parent_grants: None,
            approval_store: None,
            limited_readers: HashSet::new(),
            mcp_servers: Vec::new(),
            applied_mcp: HashMap::new(),
            mcp_revision: 0,
            workers: HashMap::new(),
            worker_idle: idle::WORKER_IDLE,
            next_idle_check: Instant::now(),
            released: HashSet::new(),
            events_tx,
            events_rx,
            imports_tx,
            imports_rx,
            import: ImportState::default(),
            import_worker: None,
            import_view: ImportIndexView::default(),
            import_batch: import_batch::ImportBatch::default(),
            chat_imports: HashMap::new(),
            observed_imports: HashMap::new(),
            observed_import_order: VecDeque::new(),
            approval_pinned_imports: HashSet::new(),
            next_import: 1,
            managed,
            managed_root,
            managed_jobs: HashMap::new(),
            managed_tx,
            managed_rx,
            next_managed: 1,
            updates: Default::default(),
            permissions: Vec::new(),
            resolved_permissions: HashSet::new(),
            pending_cli: HashMap::new(),
            cli_errors: HashMap::new(),
            connection_notices: HashMap::new(),
            connectors_needing_sign_in: HashSet::new(),
            notice_view: notices::NoticeView::default(),
            workspace_problem: None,
            handoff_dir: None,
            configs: HashMap::new(),
            config_seq: HashMap::new(),
            config_tracking: HashMap::new(),
            pending_config: HashMap::new(),
            commands: HashMap::new(),
            compactions: HashMap::new(),
            steer_runs: HashMap::new(),
            queue_holds: HashMap::new(),
            reported_compactions: HashMap::new(),
            activities: activity::Activities::default(),
            agent_turns: HashMap::new(),
            stop_issuers: HashMap::new(),
            process_token: getrandom::u64().unwrap_or_default(),
            first_tools: HashMap::new(),
            stopped_processes: HashMap::new(),
            child_updates: child_updates::ChildUpdates::default(),
            child_git: child_git::ChildGit::default(),
            processes_tx,
            processes_rx,
            agent_turn_tails: HashMap::new(),
            agent_turn_idle: AGENT_TURN_IDLE,
            diffs: HashMap::new(),
            diff_folders: HashMap::new(),
            open_diff: None,
            diff_outside_changes: false,
            diff_view: diff_view::DiffView::Full,
            diff_extra: Vec::new(),
            diff_requests: HashMap::new(),
            transcript_revisions: HashMap::new(),
            transcript_revision_seq: 1,
            diff_tx,
            diff_rx,
            next_diff: 1,
            next_permission: 1,
            next_worker: 1,
            revision: 1,
            dirty: false,
            startup_error,
            desktop_scripts: false,
            skill_parts: Default::default(),
            script_runs: Default::default(),
            script_failures: Default::default(),
            script_revision: 0,
            remote: None,
        }
    }

    /// Uses the current per-agent settings for each launch, falling back to
    /// production adapter discovery when an agent has no saved setting.
    #[must_use]
    pub fn production(store: Option<Store>) -> Self {
        let (state, error) = Self::load_state(store.as_ref());
        let settings = Arc::new(Mutex::new(state.agents.clone()));
        let launch_settings = Arc::clone(&settings);
        let launch: LaunchProvider = Arc::new(move |agent| {
            let settings = launch_settings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match settings.get(agent) {
                Some(setting) if setting.enabled => {
                    crate::agents::launch_from_fields(&setting.command, &setting.args, &setting.env)
                }
                Some(_) => Err(LaunchError::Disabled),
                None if settings.is_missing(agent) => Err(LaunchError::MissingConnector),
                None => crate::agents::launch_for(agent),
            }
        });
        let mut controller = Self::new(store, state, error, launch);
        controller.launch_settings = Some(settings);
        controller.sync_launch_settings();
        controller
    }

    pub(crate) fn script_revision(&self) -> u64 {
        self.script_revision
    }

    pub(crate) fn note_script_change(&mut self) {
        self.script_revision = self.script_revision.wrapping_add(1);
        self.touch();
    }

    pub(crate) fn enable_desktop_scripts(&mut self) {
        self.desktop_scripts = true;
        if let Some(profile) = self.profile_dir().map(Path::to_owned) {
            self.script_runs.load(&profile);
        }
    }

    pub(crate) fn script_runs(&self) -> &crate::script_runs::ScriptRuns {
        &self.script_runs
    }

    /// Runs a script with the values that its fields were given.
    pub(crate) fn run_script(
        &mut self,
        workspace: &Path,
        entry: &crate::scripts::ScopedScript,
        values: &FieldValues,
    ) -> Result<Option<PathBuf>, String> {
        if self.is_remote() {
            if entry.script.run_in_terminal {
                return self.run_remote_terminal_script(workspace, entry, values);
            }
            return self
                .forward(Command::RunScript { workspace: workspace.to_owned(), entry: entry.clone(), values: values.clone() })
                .unwrap_or(Ok(None));
        }
        if !self.desktop_scripts {
            return Err("Script runs require the Akerflux desktop app.".into());
        }
        let filled = fill(&entry.script.command, &entry.script.fields, values, Shell::local())?;
        let log = if entry.script.run_in_terminal {
            crate::system_terminal::run(workspace, &filled)?;
            None
        } else {
            Some(self.script_runs.start(workspace, entry, &filled)?)
        };
        if self.selected_diff_covers(workspace) {
            self.expect_outside_changes();
        }
        Ok(log)
    }

    pub(crate) fn stop_script_run(&mut self, id: &str) -> Result<(), String> {
        if self.is_remote() {
            return self.forward::<()>(Command::StopScriptRun { id: id.to_owned() }).unwrap_or(Ok(()));
        }
        let folder = self.script_runs.stop(id)
            .map_err(|error| format!("Could not stop the script: {error}"))?;
        if folder.is_some_and(|folder| self.selected_diff_covers(&folder)) {
            self.expect_outside_changes();
            self.refresh_selected_diff();
        }
        Ok(())
    }

    pub(crate) fn script_failure(&self) -> Option<&crate::script_runs::ScriptReport> {
        self.script_failures.iter().find_map(|id| self.script_runs.report(id))
    }

    pub(crate) fn dismiss_script_failure(&mut self, id: &str) {
        if self.is_remote() {
            let _ = self.forward_unit(Command::DismissScriptFailure { id: id.to_owned() });
        }
        self.script_failures.retain(|existing| existing != id);
    }

    /// The profile directory that owns persisted profile files such as the
    /// global script store, when a store is configured.
    #[must_use]
    pub fn profile_dir(&self) -> Option<&Path> {
        self.store.as_ref().and_then(Store::profile_dir)
    }

    #[must_use]
    pub fn threads(&self) -> &[Thread] {
        &self.chat.threads
    }

    #[must_use]
    pub fn selection(&self) -> Option<ThreadId> {
        self.chat.selection
    }

    #[must_use]
    pub fn thread(&self, id: ThreadId) -> Option<&Thread> {
        self.chat.thread(id)
    }

    /// Increments whenever the observable state changes.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// UI-only content revision for one transcript row. Rows start at zero and
    /// advance whenever a streamed, tool or compaction update changes them.
    /// This derived map is never persisted.
    #[must_use]
    pub fn transcript_revision(&self, thread: ThreadId, message: crate::domain::MessageId) -> u64 {
        self.transcript_revisions
            .get(&thread)
            .and_then(|revisions| revisions.rows.get(&message))
            .copied()
            .unwrap_or(0)
    }

    #[cfg(unix)]
    pub(crate) fn transcript_content_revision(&self, thread: ThreadId) -> u64 {
        self.transcript_revisions
            .get(&thread)
            .map_or(0, |revisions| revisions.latest)
    }

    fn note_transcript_change(&mut self, thread: ThreadId, message: crate::domain::MessageId) {
        self.transcript_revision_seq = self.transcript_revision_seq.wrapping_add(1);
        let revisions = self.transcript_revisions.entry(thread).or_default();
        revisions.latest = self.transcript_revision_seq;
        revisions.rows.insert(message, revisions.latest);
    }

    #[cfg(test)]
    pub(crate) fn test_seed_transcript(
        &mut self,
        thread: ThreadId,
        messages: Vec<crate::domain::Message>,
    ) {
        if let Some(thread) = self.chat.thread_mut(thread) {
            thread.messages = messages;
        }
        self.transcript_revisions.remove(&thread);
    }

    #[cfg(test)]
    pub(crate) fn test_queue_host_prompt(&mut self, thread: ThreadId, text: &str) {
        let chat = &mut self.chat;
        if let Some(index) = chat.index_of(thread) {
            chat.threads[index].deliver_host_prompt(&mut chat.ids, text.into(), "", "", false);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_pause_queue(&mut self, thread: ThreadId) {
        if let Some(thread) = self.chat.thread_mut(thread) {
            thread.dispatch_paused = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn test_mark_running(&mut self, thread: ThreadId) {
        // Starts a domain turn without launching an adapter.
        let chat = &mut self.chat;
        if let Some(index) = chat.index_of(thread) {
            chat.threads[index].send(&mut chat.ids, "test work");
        }
    }

    #[cfg(test)]
    pub(crate) fn test_finish_running(&mut self, thread: ThreadId) {
        let ticket = self
            .chat
            .thread(thread)
            .and_then(Thread::active_ticket)
            .unwrap();
        self.chat
            .finish_turn(thread, ticket, TurnOutcome::Completed);
    }

    #[cfg(test)]
    pub(crate) fn test_insert_transcript(
        &mut self,
        thread: ThreadId,
        index: usize,
        messages: Vec<crate::domain::Message>,
    ) {
        if let Some(thread) = self.chat.thread_mut(thread) {
            let index = index.min(thread.messages.len());
            thread.messages.splice(index..index, messages);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_edit_transcript(
        &mut self,
        thread: ThreadId,
        message: crate::domain::MessageId,
        text: impl Into<String>,
    ) {
        let text = text.into();
        if let Some(thread) = self.chat.thread_mut(thread)
            && let Some(entry) = thread.messages.iter_mut().find(|entry| entry.id == message)
        {
            entry.text = text;
        }
        self.note_transcript_change(thread, message);
    }

    #[cfg(test)]
    pub(crate) fn test_edit_transcript_kind(
        &mut self,
        thread: ThreadId,
        message: crate::domain::MessageId,
        kind: crate::domain::MessageKind,
        text: impl Into<String>,
    ) {
        let text = text.into();
        if let Some(thread) = self.chat.thread_mut(thread)
            && let Some(entry) = thread.messages.iter_mut().find(|entry| entry.id == message)
        {
            entry.kind = kind;
            entry.text = text;
        }
        self.note_transcript_change(thread, message);
    }

    #[must_use]
    pub fn startup_error(&self) -> Option<&str> {
        if let Some(global) = self.remote_global() { return global.startup_error.as_deref(); }
        self.startup_error.as_deref()
    }

    #[must_use]
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Overrides the agent-initiated turn silence window. Tests use this to
    /// avoid waiting the production four seconds.
    #[doc(hidden)]
    pub fn set_agent_turn_idle(&mut self, idle: Duration) {
        self.agent_turn_idle = idle.max(Duration::from_millis(1));
    }

    #[must_use]
    pub fn agent_settings(&self) -> &AgentSettings {
        &self.agents
    }

    #[must_use]
    pub fn ui_settings(&self) -> &UiSettings {
        &self.ui
    }

    /// Replaces the persisted interface state. Returns whether anything changed.
    /// A window keeps the change and sends it to its server soon after.
    pub fn set_ui_settings(&mut self, settings: UiSettings) -> bool {
        if self.ui == settings {
            return false;
        }
        if let Some(remote) = self.remote.as_mut() {
            remote.ui_keys.extend(remote::changed_keys(&self.ui, &settings));
        }
        self.ui = settings;
        self.touch();
        true
    }

    /// Notes the interface settings that the API changed, so that open
    /// windows take them.
    pub(crate) fn note_ui_from_api(&mut self, keys: Vec<String>) {
        self.ui_api = (self.ui_api.0.wrapping_add(1), keys);
        self.touch();
    }

    #[must_use]
    pub fn voice_settings(&self) -> &VoiceSettings {
        &self.voice
    }

    /// Replaces the persisted voice providers. The default provider is kept
    /// consistent with the provider list before the change is applied.
    pub fn set_voice_settings(&mut self, mut settings: VoiceSettings) -> bool {
        settings.normalize();
        if let Err(error) = settings.validate() {
            eprintln!("[voice] ignoring invalid settings: {error}");
            return false;
        }
        if self.voice == settings {
            return false;
        }
        self.voice = settings.clone();
        // A window on this machine shares the voice settings of its server.
        if self.remote.as_ref().is_some_and(|remote| remote.local) {
            self.fwd_unit(crate::desktop_sync::Command::SetVoiceSettings { settings });
        }
        self.touch();
        true
    }

    #[must_use]
    pub fn voice_roots(&self) -> VoiceRoots<'_> {
        VoiceRoots {
            voice: self.voice_root.as_deref(),
            keys: self.voice_key_root.as_deref(),
        }
    }

    /// The host-enforced limit on child chats per parent.
    #[must_use]
    pub fn max_subagents(&self) -> usize {
        self.policy.max_subagents
    }

    /// Changes the subagent limit for subsequent creates. The persisted policy
    /// is updated immediately; existing children are kept.
    pub fn set_max_subagents(&mut self, limit: usize) -> Result<(), String> {
        if self.is_remote() {
            // A window sends only its own change, or it would undo one that
            // another window made.
            if self.policy.max_subagents == limit {
                return Ok(());
            }
            return self.fwd(Command::SetMaxSubagents { limit });
        }
        PolicySettings::validate_max_subagents(limit)?;
        if self.policy.max_subagents == limit {
            return Ok(());
        }
        self.policy.max_subagents = limit;
        self.touch();
        Ok(())
    }

    /// Profile-owned skills used by Settings, the API, CLI and agent prompts.
    #[must_use]
    pub fn skills(&self) -> &SkillsSettings {
        &self.skills
    }

    pub fn skill_add(
        &mut self,
        name: &str,
        description: &str,
        body: &str,
        enabled: bool,
    ) -> Result<Skill, SkillError> {
        if self.is_remote() {
            return self.fwd(Command::SkillAdd { name: name.into(), description: description.into(), body: body.into(), enabled }).map_err(SkillError::Invalid);
        }
        let skill = self.skills.add(name, description, body, enabled)?;
        self.touch();
        Ok(skill)
    }

    pub fn skill_edit(
        &mut self,
        name: &str,
        new_name: Option<&str>,
        description: Option<&str>,
        body: Option<&str>,
    ) -> Result<Skill, SkillError> {
        if self.is_remote() {
            return self.fwd(Command::SkillEdit { name: name.into(), new_name: new_name.map(Into::into), description: description.map(Into::into), body: body.map(Into::into) }).map_err(SkillError::Invalid);
        }
        let skill = self
            .skills
            .edit(name, new_name, description, body)?;
        self.touch();
        Ok(skill)
    }

    pub fn skill_set_enabled(&mut self, name: &str, enabled: bool) -> Result<Skill, SkillError> {
        if self.is_remote() {
            return self.fwd(Command::SkillSetEnabled { name: name.into(), enabled }).map_err(SkillError::Invalid);
        }
        let skill = self.skills.set_enabled(name, enabled)?;
        self.touch();
        Ok(skill)
    }

    pub fn skill_remove(&mut self, name: &str) -> Result<Skill, SkillError> {
        if self.is_remote() {
            return self.fwd(Command::SkillRemove { name: name.into() }).map_err(SkillError::Invalid);
        }
        let skill = self.skills.remove(name)?;
        self.touch();
        Ok(skill)
    }

    /// The live adapter configuration for one chat. Switching chats only
    /// switches which state is shown; the per-chat selections are retained.
    #[must_use]
    pub fn session_config(&self, id: ThreadId) -> SessionConfigState {
        if let Some(view) = self.remote_view(id) { return view.config.clone(); }
        self.configs.get(&id).cloned().unwrap_or_default()
    }

    /// Whether the current session advertised a compact command and can accept
    /// one without interrupting another turn.
    #[must_use]
    pub fn can_compact(&self, id: ThreadId) -> bool {
        self.compact_error(id).is_none()
    }

    pub(crate) fn chat_activity(&self, id: ThreadId) -> &'static str {
        if let Some(text) = self.remote_text(id, |view| &view.activity) { return text; }
        if self.compacting(id) {
            return self.compacting_phrase(id);
        }
        if let Some(run) = self.compactions.get(&id) {
            return if run.confirmed || run.cancelled || run.error.is_some() {
                ""
            } else {
                "Requesting compaction…"
            };
        }
        let Some(segment) = self.chat.thread(id).and_then(Thread::current_segment) else {
            return "";
        };
        if !self
            .workers
            .get(&segment.id)
            .is_some_and(|worker| worker.state == RuntimeState::Alive && worker.setting_up)
        {
            return "";
        }
        if segment.session_id.is_none() {
            "Connecting to agent…"
        } else if segment.imported && !segment.history_known {
            "Importing session…"
        } else {
            "Resuming session…"
        }
    }

    /// Whether the agent of this chat compacts its context now.
    fn compacting(&self, id: ThreadId) -> bool {
        if let Some(run) = self.compactions.get(&id) {
            return run.started && !run.confirmed && !run.cancelled && run.error.is_none();
        }
        self.reported_compactions.values().any(|run| run.active_in(id))
    }

    pub(crate) fn transcript_needs_history(&self, id: ThreadId) -> bool {
        if let Some(view) = self.remote_view(id) { return view.needs_history; }
        self.chat.thread(id).is_some_and(|thread| {
            thread.messages.is_empty() && thread.current_segment().is_some_and(|segment| {
                segment.session_id.is_some() && !segment.history_known
            })
        })
    }

    pub(crate) fn transcript_loading(&self, id: ThreadId) -> bool {
        if let Some(view) = self.remote_view(id) { return view.transcript_loading || self.remote_transcript_pending(id); }
        self.transcript_needs_history(id) && self.chat.thread(id)
            .and_then(Thread::current_segment)
            .and_then(|segment| self.workers.get(&segment.id))
            .is_some_and(|worker| worker.state == RuntimeState::Alive && worker.setting_up)
    }

    /// Runs the explicitly advertised compact command through the ACP prompt
    /// boundary. No slash command is assumed when the adapter did not list one.
    pub fn compact(&mut self, id: ThreadId) -> Result<(), String> {
        if self.is_remote() {
            return self.fwd(Command::Compact { thread: id });
        }
        if let Some(error) = self.compact_error(id) {
            return Err(error.to_owned());
        }
        let segment = self
            .chat
            .thread(id)
            .and_then(|thread| thread.active_segment)
            .ok_or_else(|| "Send a message before compacting this chat.".to_owned())?;
        let command = self
            .commands
            .get(&(id, segment))
            .and_then(|commands| commands.compact.clone())
            .ok_or_else(|| "This agent does not advertise a compact command.".to_owned())?;
        let text = if command.starts_with('/') {
            command
        } else {
            format!("/{command}")
        };
        let ChatState { threads, ids, .. } = &mut self.chat;
        let thread = threads
            .iter_mut()
            .find(|thread| thread.id == id)
            .ok_or_else(|| "thread no longer exists".to_owned())?;
        let effect = thread
            .start_compaction(ids, text)
            .ok_or_else(|| "The chat is not ready to compact.".to_owned())?;
        let ticket = effect.ticket();
        self.compactions.insert(
            id,
            CompactRun {
                ticket,
                adapter_id: None,
                started: false,
                confirmed: false,
                cancelled: false,
                error: None,
            },
        );
        self.reset_alias_hint_counts(id);
        if let Some(prompt) = self.chat.thread(id).and_then(Thread::active_turn).map(|turn| turn.prompt) {
            self.note_transcript_change(id, prompt);
        }
        self.dispatch(effect);
        self.touch();
        Ok(())
    }

    pub(crate) fn compact_error(&self, id: ThreadId) -> Option<&'static str> {
        if let Some(view) = self.remote_view(id) { return view.compact_error.as_deref().map(remote::intern); }
        let Some(thread) = self.chat.thread(id) else {
            return Some("Thread no longer exists.");
        };
        if self.pending_cli.contains_key(&id) {
            return Some("A CLI change is in progress.");
        }
        if self.reported_compactions.values().any(|run| run.active_in(id)) {
            return Some("The agent is already compacting its context.");
        }
        if thread.status != ThreadStatus::Idle || thread.active_turn().is_some() {
            return Some("Wait for the active turn to finish or stop it before compacting.");
        }
        if thread
            .handoff
            .as_ref()
            .is_some_and(|handoff| handoff.pending)
        {
            return Some("Send a message to deliver the pending context first.");
        }
        let Some(segment) = thread.active_segment else {
            return Some("Send a message before compacting this chat.");
        };
        let worker = self.workers.get(&segment);
        if worker.is_some_and(|worker| worker.setting_up && worker.state == RuntimeState::Alive) {
            return Some("Waiting for the agent to open the session.");
        }
        if thread
            .segment(segment)
            .is_none_or(|segment| segment.session_id.is_none())
        {
            return Some("Send a message before compacting this chat.");
        }
        if !self.released.contains(&segment)
            && !worker.is_some_and(|worker| worker.state == RuntimeState::Alive)
        {
            return Some("The agent is not connected.");
        }
        if !self
            .commands
            .get(&(id, segment))
            .is_some_and(|commands| commands.compact.is_some())
        {
            return Some("This agent does not advertise a compact command.");
        }
        None
    }

    /// Refreshes the selected thread after startup or an external selection
    /// change.
    pub fn refresh_selected_diff(&mut self) -> bool {
        if self.is_remote() {
            return self.fwd_bool(Command::RefreshSelectedDiff);
        }
        let Some(id) = self.chat.selection else {
            return false;
        };
        self.refresh_diff(id)
    }

    pub(crate) fn agent_launch_provider(&self) -> LaunchProvider {
        self.launch.clone()
    }

    /// The window and the API share recent readings.
    pub(crate) fn usage_limits(&self) -> Arc<crate::limits::Cache> {
        Arc::clone(&self.limits)
    }

    /// The model catalog of the connectors. Its reads never wait for one.
    pub(crate) fn model_catalog(&self) -> Arc<crate::model_catalog::ModelCatalog> {
        Arc::clone(&self.models)
    }

    /// The enabled connectors that can start a chat, as the catalog reads them.
    /// The model catalog of every enabled connector. `refresh` reads stale
    /// lists again in the background. A window asks its server.
    pub(crate) fn model_listings(&self, refresh: bool) -> Result<Vec<crate::model_catalog::Listing>, String> {
        if let Some(calls) = self.server_calls() {
            self.server_has_models()?;
            return crate::desktop_sync::call_as(&*calls, crate::desktop_sync::Call::Models { refresh });
        }
        let connectors = self.catalog_connectors();
        self.models.forget_others(&connectors);
        if refresh {
            self.models.refresh_stale(connectors.clone());
        }
        Ok(self.models.listing(&connectors))
    }

    /// Reads the model lists of `agents` again, every list when empty, as the
    /// refresh button does.
    pub(crate) fn refresh_models(&self, agents: &[AgentId]) -> Result<(), String> {
        if let Some(calls) = self.server_calls() {
            self.server_has_models()?;
            let call = crate::desktop_sync::Call::RefreshModels { connectors: agents.to_vec() };
            return crate::desktop_sync::call_as(&*calls, call);
        }
        let mut connectors = self.catalog_connectors();
        self.models.forget_others(&connectors);
        if !agents.is_empty() {
            connectors.retain(|connector| agents.contains(&connector.id));
        }
        self.models.refresh(connectors);
        Ok(())
    }

    pub(crate) fn server_has_models(&self) -> Result<(), String> {
        let protocol = self.remote_hello().map_or(0, |hello| hello.protocol);
        if protocol < crate::desktop_sync::MODELS_PROTOCOL {
            return Err("The server runs an older Akerflux without a model catalog. Update it in Settings → Servers.".into());
        }
        Ok(())
    }

    pub(crate) fn catalog_connectors(&self) -> Vec<crate::model_catalog::Connector> {
        let settings = self.agent_settings();
        settings
            .ids()
            .filter(|id| settings.available_for_new(*id))
            .map(|id| crate::model_catalog::Connector {
                id,
                name: settings.name(id).to_owned(),
                launch: (self.launch)(id).map_err(|error| error.to_string()),
            })
            .collect()
    }

    /// Turns on the hourly refresh of the model catalog. The server and the
    /// desktop do this, tests and windows of a server do not.
    pub fn enable_model_refresh(&mut self) {
        self.models.enable_auto();
    }

    /// Updates a chat's absolute workspace. Relative paths are rejected because
    /// ACP session creation resolves files against this directory.
    pub fn set_workspace(
        &mut self,
        id: ThreadId,
        workspace: impl Into<PathBuf>,
    ) -> Result<(), String> {
        if self.is_remote() {
            return self.fwd(Command::SetWorkspace { thread: id, workspace: workspace.into() });
        }
        let workspace = workspace.into();
        if !workspace.is_absolute() {
            return Err("workspace must be an absolute path".into());
        }
        let Some(thread) = self.chat.thread_mut(id) else {
            return Err("thread no longer exists".into());
        };
        if thread.workspace == workspace {
            return Ok(());
        }
        if thread.active_segment.is_some() {
            return Err("workspace can only change before the first message".into());
        }
        thread.set_workspace(workspace)?;
        self.drop_subscriptions_outside_project(id);
        self.refresh_diff(id);
        self.touch();
        Ok(())
    }

    pub(crate) fn attach_approval_store_if_missing(
        &mut self,
        approvals: crate::api::approvals::ApprovalStore,
    ) {
        if self.approval_store.is_none() {
            self.set_approval_store(approvals);
        }
    }

    pub(super) fn has_pending_adapter_permission(&self, thread: ThreadId) -> bool {
        self.permissions.iter().any(|pending| pending.view.thread == thread)
    }

    pub fn permission_for(&self, thread: ThreadId) -> Option<PermissionView> {
        if let Some(view) = self.remote_view(thread) { return view.permission.clone(); }
        self.permissions
            .iter()
            .find(|pending| pending.view.thread == thread)
            .map(|pending| pending.view.clone())
    }

    pub(crate) fn has_live_adapter_permission(&self, request_id: &str) -> bool {
        if let Some(remote) = self.remote.as_ref() { return remote.live_request(request_id); }
        self.permissions
            .iter()
            .any(|pending| pending.request_id.as_deref() == Some(request_id))
    }

    /// Resolves exactly one offered option, or cancels with `None`. The choice
    /// is always an explicit user action; nothing is approved automatically.
    pub fn resolve_permission(&mut self, id: PermissionId, choice: Option<usize>) -> bool {
        self.resolve_permission_for(id, choice, "desktop").is_ok()
    }

    /// Resolves an adapter prompt as an authenticated owner. A store-backed
    /// native ACP prompt records the shared decision and audit before the one
    /// adapter response; a storage failure sends nothing.
    pub(crate) fn resolve_permission_for(
        &mut self,
        id: PermissionId,
        choice: Option<usize>,
        user: &str,
    ) -> Result<(), ApprovalError> {
        if self.is_remote() {
            let _ = user; return self.fwd(Command::ResolvePermission { id, choice }).map_err(ApprovalError::Invalid);
        }
        let Some(index) = self
            .permissions
            .iter()
            .position(|pending| pending.view.id == id)
        else {
            return Err(ApprovalError::NotFound);
        };
        let selected = match choice {
            Some(choice) => Some(
                self.permissions[index]
                    .option_ids
                    .get(choice)
                    .cloned()
                    .ok_or_else(|| {
                        ApprovalError::Invalid("the selected choice is not offered".into())
                    })?,
            ),
            None => None,
        };
        if let Some(request_id) = self.permissions[index].request_id.clone() {
            let Some(approvals) = self.approval_store.clone() else {
                return Err(ApprovalError::InvalidState(
                    "the approval store is unavailable".into(),
                ));
            };
            let decision = match selected {
                Some(option) => AdapterPermissionDecision::Select(option),
                None => AdapterPermissionDecision::Cancel,
            };
            let plan = approvals.check_adapter_permission(
                &request_id,
                "thread",
                decision.clone(),
                user,
            )?;
            if !self.adapter_permission_live_matches(&self.permissions[index], &plan.binding) {
                return Err(ApprovalError::InvalidState(
                    "the adapter permission request is no longer live".into(),
                ));
            }
            let (_, _, outcome) =
                approvals.decide_adapter_permission(&request_id, "thread", decision, user)?;
            let Some(index) = self
                .permissions
                .iter()
                .position(|pending| pending.view.id == id)
            else {
                return Err(ApprovalError::NotFound);
            };
            let pending = self.permissions.remove(index);
            self.resolved_permissions
                .insert((pending.view.thread, pending.view.id));
            let decision = match outcome {
                Some(option) => PermissionDecision::Selected(option),
                None => PermissionDecision::Cancelled,
            };
            self.send_permission_decision(pending, decision);
            self.touch();
            return Ok(());
        }
        let decision = match selected {
            Some(option) => PermissionDecision::Selected(option),
            None => PermissionDecision::Cancelled,
        };
        let pending = self.permissions.remove(index);
        self.resolved_permissions
            .insert((pending.view.thread, pending.view.id));
        self.send_permission_decision(pending, decision);
        self.touch();
        Ok(())
    }

    pub(crate) fn permission_was_resolved(&self, thread: ThreadId, id: u64) -> bool {
        self.resolved_permissions
            .contains(&(thread, PermissionId(id)))
    }

    /// Applies one owner CLI approve or deny decision to a live native ACP
    /// permission after matching it to the durable adapter binding.
    pub(crate) fn decide_adapter_permission(
        &mut self,
        request_id: &str,
        scope: &str,
        approve: bool,
        user: &str,
    ) -> Result<(ApprovalRequest, Option<ApprovalGrant>), ApprovalError> {
        let Some(approvals) = self.approval_store.clone() else {
            return Err(ApprovalError::InvalidState(
                "the approval store is unavailable".into(),
            ));
        };
        let decision = if approve {
            AdapterPermissionDecision::Approve
        } else {
            AdapterPermissionDecision::Deny
        };
        let plan = approvals.check_adapter_permission(request_id, scope, decision.clone(), user)?;
        let Some(index) = self
            .permissions
            .iter()
            .position(|pending| pending.request_id.as_deref() == Some(request_id))
        else {
            return Err(ApprovalError::InvalidState(
                "the adapter permission request is no longer live".into(),
            ));
        };
        if !self.adapter_permission_live_matches(&self.permissions[index], &plan.binding) {
            return Err(ApprovalError::InvalidState(
                "the adapter permission request is no longer live".into(),
            ));
        }
        let (request, grant, outcome) =
            approvals.decide_adapter_permission(request_id, scope, decision, user)?;
        let Some(index) = self
            .permissions
            .iter()
            .position(|pending| pending.request_id.as_deref() == Some(request_id))
        else {
            return Err(ApprovalError::NotFound);
        };
        let pending = self.permissions.remove(index);
        self.resolved_permissions
            .insert((pending.view.thread, pending.view.id));
        let decision = match outcome {
            Some(option) => PermissionDecision::Selected(option),
            None => PermissionDecision::Cancelled,
        };
        self.send_permission_decision(pending, decision);
        self.touch();
        Ok((request, grant))
    }

    fn adapter_permission_live_matches(
        &self,
        pending: &PendingPermission,
        binding: &AdapterPermissionBinding,
    ) -> bool {
        let Some(thread) = self.chat.thread(pending.view.thread) else {
            return false;
        };
        let Some(identity) = thread.session_identity() else {
            return false;
        };
        if identity != binding.session
            || pending.view.thread != binding.thread
            || pending.segment != binding.session.segment
            || pending.ticket.thread != binding.thread
            || pending.ticket.turn != binding.turn
            || pending.ticket.segment != binding.session.segment
            || pending.ticket.generation != binding.generation
            || pending.local_id != binding.local_id
        {
            return false;
        }
        if thread.status == ThreadStatus::Cancelling || !thread.is_current(pending.ticket) {
            return false;
        }
        let Some(worker) = self.workers.get(&pending.segment) else {
            return false;
        };
        if worker.worker != binding.worker || worker.state != RuntimeState::Alive {
            return false;
        }
        if binding.options.len() != pending.option_ids.len()
            || binding.options.len() != pending.view.options.len()
        {
            return false;
        }
        binding.options.iter().enumerate().all(|(index, choice)| {
            choice.option_id == pending.option_ids[index]
                && choice.name == pending.view.options[index]
        })
    }

    fn send_permission_decision(
        &mut self,
        pending: PendingPermission,
        decision: PermissionDecision,
    ) {
        let current = self
            .chat
            .thread(pending.view.thread)
            .is_some_and(|thread| thread.is_current(pending.ticket));
        if current {
            if let Some(worker) = self.workers.get_mut(&pending.segment) {
                worker.last_active = Instant::now();
            }
            let _ = pending.tx.send(WorkerCommand::Permission {
                local_id: pending.local_id,
                decision,
            });
        }
        if self.agent_turn(pending.view.thread) == Some(pending.ticket) {
            self.touch_agent_turn(pending.view.thread, pending.ticket);
        }
    }

    /// Applies worker events in order, leaving large bursts for subsequent
    /// polls so input and rendering can run between batches.
    pub fn poll(&mut self) -> bool {
        if self.is_remote() {
            return self.pump_remote();
        }
        let mut changed = self.expire_connection_notices(Instant::now());
        for (id, folder) in self.script_runs.poll() {
            if self.script_runs.report(&id).is_some_and(|run| run.status.failed()) {
                self.script_failures.retain(|existing| self.script_runs.report(existing).is_some());
                self.script_failures.push_back(id);
            }
            if self.selected_diff_covers(&folder) {
                changed |= self.refresh_selected_diff();
            }
        }
        if self.script_runs.running_in().any(|folder| self.selected_diff_covers(folder)) {
            self.expect_outside_changes();
        }
        let deadline = Instant::now() + WORKER_EVENT_BUDGET;
        let mut backlog = false;
        for _ in 0..MAX_WORKER_EVENTS_PER_POLL {
            let Ok(event) = self.events_rx.try_recv() else {
                break;
            };
            changed |= self.apply(event);
            if Instant::now() >= deadline {
                backlog = true;
                break;
            }
        }
        while let Ok(event) = self.imports_rx.try_recv() {
            changed |= self.apply_import(event);
        }
        changed |= self.poll_import_batch();
        while let Ok(event) = self.diff_rx.try_recv() {
            changed |= self.apply_diff(event);
        }
        while let Ok(event) = self.managed_rx.try_recv() {
            changed |= self.apply_managed(event);
        }
        while let Ok(left) = self.processes_rx.try_recv() {
            changed |= self.report_processes_left(&left);
        }
        changed |= self.poll_adapter_updates();
        if !self.is_remote() && self.models.due() {
            let connectors = self.catalog_connectors();
            self.models.forget_others(&connectors);
            self.models.refresh_stale(connectors);
        }
        changed |= self.release_idle_workers();
        if !backlog {
            changed |= self.poll_agent_turns();
        }
        changed |= self.poll_child_updates();
        changed |= self.poll_interrupted_work();
        changed |= self.deliver_issue_news();
        changed |= self.poll_limit_subscriptions();
        changed |= self.deliver_main_updates();
        if changed {
            let _ = self.settle_session_identities();
            self.touch();
        }
        self.poll_aliases();
        self.poll_worktrees();
        // A new phrase repaints the window; there is nothing to save.
        changed | self.refresh_activities(Instant::now())
    }

    /// Stops every worker and drops outstanding permissions.
    pub fn shutdown(&mut self) {
        if self.is_remote() {
            return;
        }
        self.script_runs.shutdown();
        self.close_import();
        self.close_all_chat_imports();
        for (_, job) in self.managed_jobs.drain() {
            job.cancel.store(true, Ordering::SeqCst);
            if let Some(join) = job.join {
                let _ = join.join();
            }
        }
        for (_, mut worker) in self.workers.drain() {
            worker.stop.store(true, Ordering::SeqCst);
            let _ = worker.tx.send(WorkerCommand::Shutdown);
            if let Some(join) = worker.join.take() {
                let _ = join.join();
            }
        }
        for thread in &self.chat.threads {
            if let Some(file) = thread
                .handoff
                .as_ref()
                .and_then(|handoff| handoff.file.as_ref())
            {
                handoff::remove(file);
            }
        }
        self.permissions.clear();
        self.pending_cli.clear();
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
    }

    fn sync_launch_settings(&self) {
        if let Some(settings) = &self.launch_settings {
            *settings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.agents.clone();
        }
    }

    fn dispatch(&mut self, effect: TurnEffect) {
        match effect {
            TurnEffect::Start { ticket, text } => {
                self.commit_peer_delivery(ticket);
                self.start_prompt(ticket, text);
            }
            TurnEffect::Cancel { ticket } => {
                self.permissions
                    .retain(|pending| pending.segment != ticket.segment);
                if let Some(worker) = self.workers.get(&ticket.segment) {
                    let _ = worker.tx.send(WorkerCommand::Cancel);
                }
            }
        }
    }

    /// Materializes the pending handoff for the first target prompt. The source
    /// transcript is rebuilt from local state so a restart can retry.
    fn handoff_prompt(
        &mut self,
        thread_id: ThreadId,
        ticket: TurnTicket,
    ) -> Result<Option<HandoffPrompt>, String> {
        let Some((source_id, anchor)) = self
            .chat
            .thread(thread_id)
            .and_then(|thread| thread.handoff.as_ref())
            .filter(|handoff| handoff.pending)
            .map(|handoff| (handoff.source, handoff.anchor))
        else {
            return Ok(None);
        };
        if self
            .chat
            .thread(thread_id)
            .and_then(|thread| thread.active_segment)
            != Some(ticket.segment)
        {
            return Ok(None);
        }
        let messages = self
            .chat
            .thread(source_id)
            .or_else(|| self.chat.thread(thread_id))
            .map(|thread| thread.transcript_through(anchor).to_vec())
            .unwrap_or_default();
        let messages = messages
            .into_iter()
            .filter(|message| source_id != thread_id || message.turn != Some(ticket.turn))
            .collect::<Vec<_>>();
        let Some(text) = handoff::context_text(&messages) else {
            if let Some(file) = self
                .chat
                .thread_mut(thread_id)
                .and_then(Thread::clear_handoff)
            {
                handoff::remove(&file);
            }
            return Ok(None);
        };
        let prompt = handoff::write_private(self.handoff_dir.as_deref(), &text)
            .map_err(|error| format!("Could not write the context handoff: {error}"))?;
        if let Some(previous) = self
            .chat
            .thread_mut(thread_id)
            .and_then(|thread| thread.materialize_handoff(prompt.path.clone()))
        {
            handoff::remove(&previous);
        }
        Ok(Some(prompt))
    }

    fn launch_worker(
        &mut self,
        segment: SegmentId,
        agent: AgentId,
        workspace: PathBuf,
        generation: u64,
        mut initial: Option<WorkerPrompt>,
        existing: Option<ExistingSession>,
    ) -> Result<(), String> {
        let thread_id = self.thread_for_segment(segment);
        if !workspace.is_dir() {
            if let Some(thread) = thread_id {
                self.report_workspace_problem(WorkspaceTarget::Thread(thread), &workspace);
            }
            return Err(workspace_missing_message(&workspace));
        }
        // Command advertisements belong to the current connection, including
        // when a stored session is reopened under the same segment.
        if let Some(thread) = thread_id {
            self.commands.remove(&(thread, segment));
            self.forget_skill_parts(thread);
        }
        let agent_scripts = thread_id
            .and_then(|id| self.chat_place_of(id))
            .and_then(|place| match self.ensure_agent_scripts_dir(&place.project) {
                Ok(path) => path,
                Err(error) => {
                    eprintln!("[aliases] Could not prepare the helper script directory: {error}");
                    None
                }
            });
        let thread = thread_id.and_then(|id| self.chat.thread(id));
        let mut extra_env = self.agent_launch_env(agent).collect::<Vec<_>>();
        let manual_token = extra_env
            .iter()
            .find(|(key, _)| key == "AKERFLUX_GRANT")
            .map(|(_, value)| value.to_string_lossy().into_owned());
        extra_env.retain(|(key, _)| key != "AKERFLUX_GRANT");
        // The agent works in its worktree, which the worker makes if needed.
        let worktree = thread.and_then(|thread| thread.worktree.clone());
        let worktree = match worktree {
            Some(worktree) => Some((self.worktrees()?.clone(), worktree)),
            None => None,
        };
        let workspace = worktree.as_ref().map_or(workspace, |(_, own)| own.folder.clone());
        let protect = worktree
            .as_ref()
            .map(|(_, own)| own.project.clone())
            .filter(|project| self.project_contents(project).main_checkout_read_only());
        let introduction = thread
            .filter(|thread| existing.is_none() || thread.completed_turns.is_empty())
            .and_then(|thread| self.introduction(thread));
        let mut commands_hint = None;
        if let Some(thread) = thread {
            if let Some(grants) = &self.parent_grants {
                let token = grants.token(thread.id, agent, manual_token)?;
                extra_env.push(("AKERFLUX_GRANT".into(), token.into()));
                commands_hint = Some(commands_hint_for(
                    !thread.agent_created && thread.subagent.is_none(),
                    thread.subagent.is_some(),
                    &self.aliases_hint(thread.id),
                ));
            } else if let Some(token) = manual_token {
                extra_env.push(("AKERFLUX_GRANT".into(), token.into()));
            }
        }
        let subagent = thread.and_then(|thread| thread.subagent.clone());
        // Every chat has it, because any chat can become a subagent later.
        if let Some(id) = thread_id {
            let marker = self.chat_marker(id);
            extra_env.push((child_processes::CHAT_MARKER.into(), marker.into()));
        }
        // Not a whole value: the connection puts this folder before its own PATH.
        if let Some(folder) = self.alias_command_dir() {
            extra_env.push(("PATH".into(), folder.into()));
        }
        self.first_tools.remove(&segment);
        if let Some(previous) = self.workers.remove(&segment) {
            self.finish_reported_compactions(segment, None, "Compaction interrupted.");
            self.abandon_alias_steer(segment);
            previous.stop.store(true, Ordering::SeqCst);
            let _ = previous.tx.send(WorkerCommand::Shutdown);
            if let Some(thread) = thread_id.and_then(|id| self.chat.thread_mut(id)) {
                thread.fail_pending_steers(
                    segment,
                    "The connection was replaced while steering; delivery is uncertain.",
                );
            }
        }
        let worker_id = self.next_worker;
        self.next_worker = self.next_worker.wrapping_add(1);
        let (tx, rx) = mpsc::channel();
        let events = self.events_tx.clone();
        let launch = self.launch.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let mcp_servers = thread_id.map_or_else(|| self.mcp_servers.clone(), |id| self.mcp_servers_for(id));
        if let (Some(thread), Some(prompt)) = (thread_id, initial.as_mut()) {
            prompt.mcp_hint = self.mcp_description_hint_for(thread, &mcp_servers);
        }
        self.released.remove(&segment);
        // A chat moved to another project has a new session but keeps its settings.
        let restore = thread_id
            .and_then(|id| self.chat.thread(id)?.segment(segment))
            .filter(|segment| existing.is_some() || segment.session_id.is_none())
            .map(|segment| segment.settings.clone())
            .unwrap_or_default();
        let start_mode = self
            .agents
            .get(agent)
            .filter(|_| existing.is_none())
            .and_then(AgentSetting::start_mode)
            .map(|default| StartMode {
                default,
                used: thread_id
                    .and_then(|id| self.chat.thread(id)?.segment(segment))
                    .map(|segment| segment.settings.clone())
                    .unwrap_or_default(),
            });
        let setup = WorkerSetup {
            restore,
            start_mode,
            worker: worker_id,
            segment,
            agent,
            workspace,
            generation,
            initial,
            existing,
            extra_env,
            subagent,
            introduction,
            commands_hint,
            worktree,
            protect,
            agent_scripts,
            mcp_servers: mcp_servers.clone(),
            stop: Arc::clone(&stop),
        };
        let join = thread::Builder::new()
            .name(format!("akerflux-segment-{}", segment.get()))
            .spawn(move || worker_main(setup, launch, rx, events));
        match join {
            Ok(join) => {
                if let Some(thread) = thread_id {
                    self.applied_mcp.insert(thread, mcp_servers);
                    self.mcp_revision = self.mcp_revision.wrapping_add(1);
                }
                self.workers.insert(
                    segment,
                    WorkerHandle {
                        worker: worker_id,
                        tx,
                        stop,
                        state: RuntimeState::Alive,
                        setting_up: true,
                        supports_images: false,
                        supports_steering: false,
                        join: Some(join),
                        pid: 0,
                        reopenable: false,
                        last_active: Instant::now(),
                    },
                );
                Ok(())
            }
            Err(error) => {
                self.workers.insert(
                    segment,
                    WorkerHandle {
                        worker: worker_id,
                        tx,
                        stop,
                        state: RuntimeState::Failed,
                        setting_up: false,
                        supports_images: false,
                        supports_steering: false,
                        join: None,
                        pid: 0,
                        reopenable: false,
                        last_active: Instant::now(),
                    },
                );
                Err(format!("Could not start a worker: {error}"))
            }
        }
    }

    fn push_notice(&mut self, thread_id: ThreadId, kind: MessageKind, text: impl Into<String>) {
        let ChatState { threads, ids, .. } = &mut self.chat;
        if let Some(thread) = threads.iter_mut().find(|thread| thread.id == thread_id) {
            thread.push_notice(ids, kind, text);
        }
    }

    fn apply_session_info(
        &mut self,
        thread_id: ThreadId,
        segment: SegmentId,
        info: &acp::wire::SessionInfoUpdate,
    ) -> bool {
        let Some(thread) = self
            .chat
            .thread_mut(thread_id)
            .filter(|thread| thread.active_segment == Some(segment))
        else {
            return false;
        };
        let title_changed = info
            .title
            .value()
            .is_some_and(|title| thread.apply_adapter_title(title));
        let updated_at = info.updated_at.value().and_then(|date| activity_date(date));
        let previous = thread.updated_at;
        thread.updated_at = previous.max(updated_at);
        title_changed || previous != thread.updated_at
    }

    fn request_adapter_title(&self, id: ThreadId, segment: SegmentId) {
        let Some(thread) = self.chat.thread(id).filter(|thread| {
            thread.active_segment == Some(segment) && thread.needs_adapter_title()
        }) else {
            return;
        };
        if let Some(worker) = self.workers.get(&segment) {
            let _ = worker.tx.send(WorkerCommand::ReadTitle {
                workspace: thread.folder().to_owned(),
            });
        }
    }

    fn apply_available_commands(
        &mut self,
        thread_id: ThreadId,
        segment: SegmentId,
        update: &AvailableCommandsUpdate,
    ) -> bool {
        let compact = update.available_commands.iter().find_map(|command| {
            let name = command.name.trim();
            let name = name.strip_prefix('/').unwrap_or(name);
            name.eq_ignore_ascii_case("compact")
                .then(|| name.to_owned())
        });
        let key = (thread_id, segment);
        let mut skills = update.available_commands.iter().filter_map(|command| {
            command.name.trim().trim_start_matches('/').strip_prefix('$')
                .filter(|name| !name.is_empty()).map(str::to_owned)
        }).collect::<Vec<_>>();
        skills.sort();
        skills.dedup();
        if compact.is_none() && skills.is_empty() {
            return self.commands.remove(&key).is_some();
        }
        let commands = SessionCommands { compact, skills };
        let changed = self.commands.get(&key) != Some(&commands);
        self.commands.insert(key, commands);
        changed
    }

    pub(crate) fn advertised_skills(&self, thread: ThreadId) -> &[String] {
        if let Some(view) = self.remote_view(thread) {
            return &view.advertised_skills;
        }
        self.thread(thread).and_then(|thread| thread.active_segment)
            .and_then(|segment| self.commands.get(&(thread, segment)))
            .map_or(&[], |commands| commands.skills.as_slice())
    }

    fn cancel_permission(&self, segment: SegmentId, local_id: u64) {
        if let Some(worker) = self.workers.get(&segment) {
            let _ = worker.tx.send(WorkerCommand::Permission {
                local_id,
                decision: PermissionDecision::Cancelled,
            });
        }
    }

    fn stop_worker(&mut self, segment: SegmentId) {
        if let Some(worker) = self.workers.remove(&segment) {
            self.finish_reported_compactions(segment, None, "Compaction interrupted.");
            self.abandon_alias_steer(segment);
            worker.stop.store(true, Ordering::SeqCst);
            let _ = worker.tx.send(WorkerCommand::Shutdown);
        }
    }

    fn thread_for_segment(&self, segment: SegmentId) -> Option<ThreadId> {
        self.chat
            .threads
            .iter()
            .find(|thread| thread.segment(segment).is_some())
            .map(|thread| thread.id)
    }
}

const LEGACY_MODE_ID: &str = "$legacy-mode";
const LEGACY_MODEL_ID: &str = "$legacy-model";

fn session_setup_error(
    agent: AgentId,
    error: &acp::Error,
    auth_methods: &[acp::AuthMethod],
    command: Option<&Path>,
) -> String {
    let rpc = match error {
        acp::Error::Rpc { method, error } => Some((method.as_str(), error.as_ref())),
        _ => None,
    };
    if let Some((_, rpc)) = rpc
        && agents::rpc_requires_sign_in(rpc)
    {
        return session_sign_in_error(agent, auth_methods, command);
    }
    if let Some((method, _)) = rpc
        && rpc_code(error) == Some(-32601)
    {
        return format!(
            "{} does not support {method}; update the adapter or choose another agent.",
            agent.display_name()
        );
    }
    error.to_string()
}

fn session_sign_in_error(
    agent: AgentId,
    auth_methods: &[acp::AuthMethod],
    command: Option<&Path>,
) -> String {
    let methods = auth_methods
        .iter()
        .map(acp::AuthMethod::name)
        .collect::<Vec<_>>()
        .join(", ");
    let methods = if methods.is_empty() {
        String::new()
    } else {
        format!(" Advertised sign-in methods: {methods}.")
    };
    let hint = command
        .and_then(|command| command.to_str())
        .and_then(|command| managed::login_hint_for_command(agent, command))
        .unwrap_or_else(|| agent.login_hint().to_owned());
    format!(
        "{} requires sign-in. {}{methods}",
        agent.display_name(),
        hint
    )
}

fn rpc_code(error: &acp::Error) -> Option<i32> {
    match error {
        acp::Error::Rpc { error, .. } => Some(error.code),
        _ => None,
    }
}

/// A concrete next step for an adapter that reported an authentication error.
#[must_use]
pub fn login_hint(agent: AgentId) -> &'static str {
    agent.login_hint()
}

fn send_worker_event(
    events: &Sender<WorkerEvent>,
    worker: u64,
    segment: SegmentId,
    generation: u64,
    kind: WorkerEventKind,
) -> bool {
    events
        .send(WorkerEvent {
            worker,
            segment,
            generation,
            kind,
        })
        .is_ok()
}
