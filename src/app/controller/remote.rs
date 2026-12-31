//! The controller across a connection.
//!
//! On the server, `MirrorCache` builds what changed for one window and
//! `execute_remote` runs a window's command. In the window, the controller is
//! a replica without a store or agents: changing methods forward to the server
//! and every sync reply replaces the state it carries.

use super::*;
use crate::desktop_sync::{
    Calls, Command, DiffMirror, GlobalView, Hello, NEWEST_TRANSCRIPT_BUDGET, ScriptsMirror, SettingsMirror, SyncReply,
    TAIL_MESSAGES, TRANSCRIPT_BUDGET, ThreadView, TranscriptDelta, TranscriptPart, WorktreesMirror,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeSet;

/// What one window was sent, so the next sync sends only the changes.
#[derive(Default)]
pub struct MirrorCache {
    started: bool,
    revision: Option<u64>,
    order: Vec<ThreadId>,
    selection: Option<ThreadId>,
    meta: HashMap<ThreadId, Thread>,
    open: Vec<ThreadId>,
    /// The window takes a transcript from its latest messages back.
    pub newest_first: bool,
    transcripts: HashMap<ThreadId, SentTranscript>,
    views: HashMap<ThreadId, ThreadView>,
    settings: Option<SettingsMirror>,
    global: Option<GlobalView>,
    diffs: Option<Vec<(PathBuf, u64, bool, bool)>>,
    diff_places: Option<(Vec<(ThreadId, PathBuf)>, Option<PathBuf>)>,
    scripts: Option<(u64, Vec<String>, u64, BTreeSet<PathBuf>)>,
    worktrees: Option<WorktreesMirror>,
    show: Option<u64>,
    /// The MCP registry as read at a revision, since reading it means a file.
    mcp: Option<(u64, Result<crate::mcp::connections::Connections, String>)>,
}

/// The run of a chat's messages that a window has, from message `start` on.
#[derive(Default)]
struct SentTranscript {
    start: usize,
    messages: Vec<Message>,
}

/// Where the run of messages before `end` starts that fits into `budget`
/// bytes, and its size. It holds at least one message. A large one before the
/// latest replies waits, so that they show first.
fn run_start(messages: &[Message], end: usize, budget: usize) -> (usize, usize) {
    let mut start = end;
    let mut bytes = 0;
    while start > 0 {
        let size = wire_size(&messages[start - 1]);
        if start < end && bytes + size > budget {
            break;
        }
        start -= 1;
        bytes += size;
    }
    (start, bytes)
}

fn wire_size(message: &Message) -> usize {
    serde_json::to_vec(message).map_or(0, |encoded| encoded.len())
}

impl MirrorCache {
    /// What brings the window's copy of an open chat up to date, within
    /// `budget` bytes. Returns whether more waits.
    fn sync_transcript(
        &mut self,
        id: ThreadId,
        host: &[Message],
        budget: &mut usize,
        deltas: &mut Vec<TranscriptDelta>,
    ) -> bool {
        // A chat just opened gets its transcript once even when it is empty,
        // or the window waits for messages that do not exist.
        let first = self.transcripts.get(&id).is_none_or(|sent| sent.start > host.len());
        let newest_first = self.newest_first;
        let sent = self.transcripts.entry(id).or_default();
        if first && newest_first {
            let (start, bytes) = run_start(host, host.len(), NEWEST_TRANSCRIPT_BUDGET.min(*budget));
            *budget = budget.saturating_sub(bytes);
            *sent = SentTranscript { start, messages: host[start..].to_vec() };
            deltas.push(TranscriptDelta {
                thread: id,
                from: start,
                messages: sent.messages.clone(),
                len: host.len(),
                complete: start == 0,
                part: Some(TranscriptPart::Newest),
            });
            return start > 0;
        }
        let known = &host[sent.start..];
        let common = sent.messages.len().min(known.len());
        let same = sent
            .messages
            .iter()
            .zip(known)
            .position(|(sent, host)| sent != host)
            .unwrap_or(common);
        if first || same != sent.messages.len() || sent.messages.len() != known.len() {
            let from = sent.start + same;
            let mut end = from;
            let mut bytes = 0;
            while end < host.len() && (end == from || bytes < *budget) {
                bytes += wire_size(&host[end]);
                end += 1;
            }
            *budget = budget.saturating_sub(bytes);
            sent.messages.truncate(same);
            sent.messages.extend_from_slice(&host[from..end]);
            deltas.push(TranscriptDelta {
                thread: id,
                from,
                messages: host[from..end].to_vec(),
                len: host.len(),
                complete: sent.start == 0 && end == host.len(),
                part: newest_first.then_some(TranscriptPart::Change),
            });
        }
        // Older messages follow once the window has the latest ones.
        let latest = sent.start + sent.messages.len() == host.len();
        if latest && sent.start > 0 && *budget > 0 {
            let (start, bytes) = run_start(host, sent.start, *budget);
            *budget = budget.saturating_sub(bytes);
            let older = host[start..sent.start].to_vec();
            sent.messages.splice(0..0, older.iter().cloned());
            sent.start = start;
            deltas.push(TranscriptDelta {
                thread: id,
                from: start,
                messages: older,
                len: host.len(),
                complete: start == 0,
                part: Some(TranscriptPart::Older),
            });
        }
        sent.start > 0 || sent.start + sent.messages.len() < host.len()
    }

    pub fn sync(&mut self, controller: &Controller, open: &[ThreadId], approvals: &Value) -> SyncReply {
        let mut reply = SyncReply {
            full: !self.started,
            ..SyncReply::default()
        };
        self.started = true;
        let open_changed = self.open != open;
        if open_changed || self.revision != Some(controller.revision()) {
            self.revision = Some(controller.revision());
            let order = controller
                .chat
                .threads
                .iter()
                .map(|thread| thread.id)
                .collect::<Vec<_>>();
            for thread in &controller.chat.threads {
                let tail = if open.contains(&thread.id) { 0 } else { TAIL_MESSAGES };
                let summary = thread.summary(tail);
                if self.meta.get(&thread.id) != Some(&summary) {
                    reply.threads.push(summary.clone());
                    self.meta.insert(thread.id, summary);
                }
            }
            let present = order.iter().copied().collect::<HashSet<_>>();
            let removed = self
                .meta
                .keys()
                .filter(|id| !present.contains(id))
                .copied()
                .collect::<Vec<_>>();
            for id in &removed {
                self.meta.remove(id);
                self.views.remove(id);
            }
            reply.removed = removed;
            if order != self.order || reply.full {
                reply.order = Some(order.clone());
                self.order = order;
            }
            if controller.chat.selection != self.selection || reply.full {
                reply.selection = Some(controller.chat.selection);
                self.selection = controller.chat.selection;
            }
            if self.mcp.as_ref().is_none_or(|(revision, _)| *revision != controller.mcp_revision) {
                self.mcp = Some((controller.mcp_revision, controller.mcp_connections()));
            }
            let (mcp, mcp_error) = match self.mcp.as_ref().map(|(_, registry)| registry) {
                Some(Ok(registry)) => (Some(registry.clone()), None),
                Some(Err(error)) => (None, Some(error.clone())),
                None => (None, None),
            };
            let mut projects = controller.project_settings.as_ref().ok().cloned();
            let project_git = projects.as_mut().map(|settings| std::mem::take(&mut settings.git))
                .unwrap_or_default();
            let settings = SettingsMirror {
                agents: controller.agents.clone(),
                policy: controller.policy.clone(),
                skills: controller.skills.clone(),
                managed: controller.managed.clone(),
                managed_root: controller.managed_root.clone(),
                ids: controller.chat.ids.clone(),
                projects,
                project_git,
                projects_error: controller.project_settings.as_ref().err().cloned(),
                aliases: controller.aliases().all().to_vec(),
                mcp,
                mcp_error,
                issue_settings: controller.issues.settings_map().clone(),
                issues_revision: controller.issues_revision,
                mcp_revision: controller.mcp_revision,
                storage_revision: controller.storage_revision,
                ui: Some(controller.ui.clone()),
                ui_api: controller.ui_api.clone(),
                voice: controller.voice.clone(),
            };
            if self.settings.as_ref() != Some(&settings) {
                reply.settings = Some(Box::new(settings.clone()));
                self.settings = Some(settings);
            }
        }
        self.transcripts.retain(|id, _| open.contains(id));
        let mut budget = TRANSCRIPT_BUDGET;
        for id in open {
            let Some(thread) = controller.chat.thread(*id) else {
                continue;
            };
            reply.more |= self.sync_transcript(*id, &thread.messages, &mut budget, &mut reply.transcripts);
        }
        self.open = open.to_vec();
        let registry = self.mcp.as_ref().and_then(|(_, registry)| registry.as_ref().ok());
        for thread in &controller.chat.threads {
            let view = controller.thread_view(thread.id, registry);
            if self.views.get(&thread.id) != Some(&view) {
                reply.views.push((thread.id, view.clone()));
                self.views.insert(thread.id, view);
            }
        }
        if self.show != Some(controller.show_request.0) || reply.full {
            self.show = Some(controller.show_request.0);
            reply.show = controller.show_request.1.map(|id| (controller.show_request.0, id));
        }
        let worktrees = controller.worktrees_mirror();
        if self.worktrees.as_ref() != Some(&worktrees) {
            reply.worktrees = Some(Box::new(worktrees.clone()));
            self.worktrees = Some(worktrees);
        }
        let global = controller.global_view(approvals);
        if self.global.as_ref() != Some(&global) {
            reply.global = Some(Box::new(global.clone()));
            self.global = Some(global);
        }
        // Diffs are large, so their revisions decide whether they go again.
        let mut marks = controller
            .diffs
            .iter()
            .map(|(folder, diff)| (folder.clone(), diff.revision, diff.loading, diff.summary_only))
            .collect::<Vec<_>>();
        marks.sort();
        let mut folders = controller
            .diff_folders
            .iter()
            .map(|(id, folder)| (*id, folder.clone()))
            .collect::<Vec<_>>();
        folders.sort();
        let places = (folders, controller.open_diff.clone());
        if self.diffs.as_ref() != Some(&marks) || self.diff_places.as_ref() != Some(&places) {
            reply.diffs = Some(Box::new(DiffMirror {
                diffs: controller
                    .diffs
                    .iter()
                    .map(|(folder, diff)| (folder.clone(), diff.clone()))
                    .collect(),
                folders: places.0.clone(),
                open: places.1.clone(),
            }));
            self.diffs = Some(marks);
            self.diff_places = Some(places);
        }
        let marks = (
            controller.script_runs.revision(),
            controller.script_failures.iter().cloned().collect::<Vec<_>>(),
            controller.script_revision,
            controller.chat.threads.iter().map(|thread| thread.workspace.clone()).collect(),
        );
        if self.scripts.as_ref() != Some(&marks) {
            let (entries, load_error) = match controller.profile_dir() {
                Some(profile) => {
                    let folders = marks.3.iter().cloned();
                    let (entries, error) = crate::scripts::ScriptStore::new(profile).managed_scripts(folders);
                    (entries, error.map(|error| error.to_string()))
                }
                None => (Vec::new(), None),
            };
            reply.scripts = Some(Box::new(ScriptsMirror {
                reports: controller.script_runs.reports().cloned().collect(),
                index: controller.script_runs.index().map(Path::to_path_buf),
                last_started: controller.script_runs.last_started().map(str::to_owned),
                failures: controller.script_failures.iter().cloned().collect(),
                entries,
                load_error,
            }));
            self.scripts = Some(marks);
        }
        reply
    }
}

/// One connection to a server, as the window's replica sees it.
pub trait RemoteLink {
    /// Runs `command` on the server. Returns what arrived before the reply, in
    /// order, and the reply.
    fn command(&mut self, command: &Command) -> (Vec<LinkEvent>, Result<CommandReply, String>);
    /// Asks for changes when it is time and returns what arrived.
    fn poll(&mut self, open: &[ThreadId]) -> Vec<LinkEvent>;
    /// The server's name when the adapter runs elsewhere, over SSH or in WSL.
    fn server_name(&self) -> Option<String> {
        None
    }
    /// While the connection is down: try again at the next poll.
    fn retry_now(&mut self) {}
    /// Start the server: try again at the next poll and start the server
    /// there if it does not run. Other attempts only connect.
    fn start_now(&mut self) {
        self.retry_now();
    }
    /// A connection attempt is under way.
    fn reconnecting(&self) -> bool {
        false
    }
}

pub struct CommandReply {
    pub result: Result<Value, String>,
    pub sync: SyncReply,
}

pub enum LinkEvent {
    Sync(SyncReply),
    Connected(Box<Hello>),
    Lost(String),
}

/// The state that only the server can tell, kept by the window's replica.
pub(super) struct Remote {
    link: Box<dyn RemoteLink>,
    views: HashMap<ThreadId, ThreadView>,
    global: GlobalView,
    /// Chats whose whole transcript this window has.
    full: HashSet<ThreadId>,
    /// The last opened chats, the selected one first. They stay open for the
    /// server, so that going back to one loads nothing.
    kept: Vec<ThreadId>,
    /// Chats whose transcript comes newest first: the message of the server's
    /// copy that the window's one starts with.
    starts: HashMap<ThreadId, usize>,
    /// History being assembled while the window continues to show its cached messages.
    partial_transcripts: HashMap<ThreadId, Vec<Message>>,
    hello: Option<Hello>,
    lost: Option<String>,
    /// The server announced Exit Akerflux: its windows close.
    exiting: bool,
    changed: bool,
    /// The server runs on this machine and shares its files.
    pub(super) local: bool,
    /// The scripts of the server's chats.
    scripts: Option<(Vec<crate::scripts::ScopedScript>, Option<String>)>,
    /// SSH command words that reach the server, for scripts run in a terminal.
    target: Option<crate::link::ServerTarget>,
    /// Calls to the server that any thread may send.
    calls: Option<Calls>,
    /// The interface settings changed here and wait to go to the server.
    pub(super) ui_keys: BTreeSet<String>,
    /// Settings from the server that the window has yet to show.
    server_settings: Option<ServerSettings>,
    ui_api_seen: Option<u64>,
    show_seen: Option<u64>,
    revisions: Option<(u64, u64, u64)>,
    mcp: Result<crate::mcp::connections::Connections, String>,
    pub(super) worktrees: WorktreesMirror,
    /// The chat whose diff contents this window shows, and whether the
    /// server of this connection has heard it.
    pub(super) shown_diff: Option<ThreadId>,
    pub(super) shown_diff_sent: bool,
    /// Open chats whose transcript came with a gap; they leave the sync
    /// request until the server forgets what it sent and starts again.
    restart: HashSet<ThreadId>,
    /// Folders of an SSH server that were looked up lately.
    folders: std::sync::Mutex<HashMap<PathBuf, (std::time::Instant, Option<PathBuf>)>>,
    /// When the window last told the server that files may change outside.
    pub(super) outside_at: Option<std::time::Instant>,
    /// Programs that an SSH server found, by name, until the next rescan.
    resolved: std::sync::Mutex<HashMap<String, Option<PathBuf>>>,
}

static EMPTY_VIEW: ThreadView = ThreadView {
    state: String::new(),
    activity: String::new(),
    working: String::new(),
    compact_error: None,
    config: SessionConfigState {
        options: Vec::new(),
        usage: None,
    },
    permission: None,
    notice: None,
    sign_in_required: None,
    cli_pending: false,
    cli_error: None,
    job_note: String::new(),
    transcript_loading: false,
    needs_history: false,
    steerable: Vec::new(),
    steer_waiting: Vec::new(),
    live_requests: Vec::new(),
    advertised_skills: Vec::new(),
    mcp_pending: false,
};

/// The window shows these strings as `&'static str`; the server sends them as
/// text. The set is small and fixed by the server's code.
pub(super) fn intern(text: &str) -> &'static str {
    static STRINGS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut strings = STRINGS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = strings.iter().find(|known| **known == text) {
        return found;
    }
    let leaked: &'static str = Box::leak(text.to_owned().into_boxed_str());
    strings.push(leaked);
    leaked
}

impl Controller {
    /// A replica for a window. `local` says that the server runs on this
    /// machine and shares its files. `calls` reach the server's stores; without
    /// them, as in tests, the window has none.
    #[must_use]
    pub fn remote(
        link: Box<dyn RemoteLink>,
        ui: UiSettings,
        voice: VoiceSettings,
        local: bool,
        calls: Option<Calls>,
    ) -> Self {
        let mut state = PersistedState::empty(ui);
        state.voice = voice;
        let launch: LaunchProvider = Arc::new(|_| Err(LaunchError::Disabled));
        let mut controller = Self::new(None, state, None, launch);
        if let Some(calls) = &calls {
            controller.issues = crate::issues::IssueStore::remote(calls.clone());
            controller.storage = crate::project_storage::ProjectStorage::remote(calls.clone());
        }
        controller.remote = Some(Box::new(Remote {
            link,
            views: HashMap::new(),
            global: GlobalView::default(),
            full: HashSet::new(),
            kept: Vec::new(),
            starts: HashMap::new(),
            partial_transcripts: HashMap::new(),
            hello: None,
            lost: None,
            exiting: false,
            changed: true,
            local,
            scripts: None,
            target: None,
            calls,
            ui_keys: BTreeSet::new(),
            server_settings: None,
            ui_api_seen: None,
            show_seen: None,
            revisions: None,
            mcp: Err("The server has not sent its MCP connections yet.".into()),
            worktrees: WorktreesMirror::default(),
            shown_diff: None,
            shown_diff_sent: false,
            restart: HashSet::new(),
            folders: std::sync::Mutex::default(),
            resolved: std::sync::Mutex::default(),
            outside_at: None,
        }));
        controller
    }

    /// Calls to this window's server, for parts of the window that run on
    /// other threads.
    #[must_use]
    pub fn server_calls(&self) -> Option<Calls> {
        self.remote.as_ref().and_then(|remote| remote.calls.clone())
    }

    /// Calls to a server over SSH or in WSL; `None` when the server shares
    /// this machine's files and programs.
    #[must_use]
    pub fn ssh_calls(&self) -> Option<Calls> {
        self.remote.as_ref().filter(|remote| !remote.local).and_then(|remote| remote.calls.clone())
    }

    pub fn server_name(&self) -> Option<String> {
        self.remote.as_ref().and_then(|remote| remote.link.server_name())
    }

    /// Where the machine of the chats finds `program`: this one, or the
    /// server of an SSH window.
    #[must_use]
    pub fn server_resolve(&self, program: &str) -> Option<PathBuf> {
        let Some((remote, calls)) = self
            .remote
            .as_ref()
            .filter(|remote| !remote.local)
            .and_then(|remote| Some((remote, remote.calls.as_ref()?)))
        else {
            return crate::agents::resolve(program);
        };
        let mut known = remote.resolved.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(path) = known.get(program) {
            return path.clone();
        }
        let call = crate::desktop_sync::Call::Resolve { program: program.to_owned() };
        let path = crate::desktop_sync::call_as::<Option<PathBuf>>(&**calls, call).ok().flatten();
        known.insert(program.to_owned(), path.clone());
        path
    }

    /// Makes the next [`Self::server_resolve`] ask the server again.
    pub fn forget_resolved(&self) {
        if let Some(remote) = self.remote.as_ref() {
            remote.resolved.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        }
    }

    /// The canonical form of a folder where the chats run: on this machine,
    /// or on the server of an SSH window. `None` when there is no such folder.
    #[must_use]
    pub fn server_folder(&self, path: &Path) -> Option<PathBuf> {
        let Some((remote, calls)) = self
            .remote
            .as_ref()
            .filter(|remote| !remote.local)
            .and_then(|remote| Some((remote, remote.calls.as_ref()?)))
        else {
            return std::fs::canonicalize(path).ok().filter(|canonical| canonical.is_dir());
        };
        // Panels ask on every refresh; an answer over SSH stays a while.
        let mut known = remote.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, folder)) = known.get(path)
            && at.elapsed() < std::time::Duration::from_secs(5)
        {
            return folder.clone();
        }
        let call = crate::desktop_sync::Call::Folder { path: path.to_owned() };
        let folder = crate::desktop_sync::call_as::<Option<PathBuf>>(&**calls, call).ok().flatten();
        known.insert(path.to_owned(), (std::time::Instant::now(), folder.clone()));
        folder
    }

    /// The adapter updates that the server sent.
    pub(super) fn remote_updates(&self) -> Option<&crate::desktop_sync::UpdatesMirror> {
        self.remote.as_ref().map(|remote| &remote.global.updates)
    }

    /// The MCP registry that the server sent.
    pub(super) fn remote_mcp(&self) -> Option<Result<crate::mcp::connections::Connections, String>> {
        self.remote.as_ref().map(|remote| remote.mcp.clone())
    }

    /// Where voice keeps its models and keys: on this machine, in `config`.
    pub fn set_voice_roots(&mut self, config: &Path) {
        self.voice_root = Some(config.join("managed").join("voice"));
        self.voice_key_root = Some(config.join("voice-keys"));
    }

    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// The server build, once the window has connected.
    #[must_use]
    pub fn remote_hello(&self) -> Option<&Hello> {
        self.remote.as_ref().and_then(|remote| remote.hello.as_ref())
    }

    /// Why the connection to the server is down, while it is.
    #[must_use]
    pub fn remote_lost(&self) -> Option<&str> {
        self.remote.as_ref().and_then(|remote| remote.lost.as_deref())
    }

    /// The server announced Exit Akerflux, which closes its windows too.
    #[must_use]
    pub fn remote_exiting(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| remote.exiting)
    }

    /// A reconnect to the lost server is under way.
    #[must_use]
    pub fn remote_reconnecting(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| remote.link.reconnecting())
    }

    /// Tries to reach the lost server again at the next poll.
    pub fn reconnect_now(&mut self) {
        if let Some(remote) = self.remote.as_mut() {
            remote.link.retry_now();
        }
    }

    /// Reconnects and starts the server over SSH if it does not run there.
    pub fn start_server_now(&mut self) {
        if let Some(remote) = self.remote.as_mut() {
            remote.link.start_now();
        }
    }

    pub(crate) fn remote_global(&self) -> Option<&GlobalView> {
        self.remote.as_ref().map(|remote| &remote.global)
    }

    pub(super) fn remote_view(&self, id: ThreadId) -> Option<&ThreadView> {
        self.remote
            .as_ref()
            .map(|remote| remote.views.get(&id).unwrap_or(&EMPTY_VIEW))
    }

    pub(super) fn remote_text(&self, id: ThreadId, field: fn(&ThreadView) -> &str) -> Option<&'static str> {
        self.remote_view(id).map(|view| intern(field(view)))
    }

    /// The scripts of the server's chats, for a window whose server does
    /// not share this machine's files.
    pub(crate) fn remote_scripts(&self) -> Option<&(Vec<crate::scripts::ScopedScript>, Option<String>)> {
        self.remote.as_ref().and_then(|remote| remote.scripts.as_ref())
    }

    /// The server over SSH or in WSL, for scripts run in a terminal.
    pub fn set_remote_target(&mut self, target: crate::link::ServerTarget) {
        if let Some(remote) = self.remote.as_mut() {
            remote.target = Some(target);
        }
    }

    /// A terminal script of a window: on this machine, or on the server over
    /// SSH or in WSL, in a terminal of this machine.
    pub(super) fn run_remote_terminal_script(
        &self,
        workspace: &Path,
        entry: &crate::scripts::ScopedScript,
        values: &FieldValues,
    ) -> Result<Option<PathBuf>, String> {
        let script = &entry.script;
        let Some(target) = self.remote.as_ref().and_then(|remote| remote.target.as_ref()) else {
            let filled = fill(&script.command, &script.fields, values, Shell::local())?;
            crate::system_terminal::run(workspace, &filled)?;
            return Ok(None);
        };
        // How ssh.exe and wsl.exe read a value on their command line is not
        // checked on Windows.
        if cfg!(windows) && !script.fields.is_empty() {
            return Err("From Windows, a script with fields runs on the server in the background only. \
                        Turn off Run in terminal."
                .into());
        }
        let filled = fill(&script.command, &script.fields, values, Shell::Posix)?;
        crate::server_files::open_terminal_of(Some(target), workspace, &filled.setup, Some(&filled.command))?;
        Ok(None)
    }

    /// Whether the selected chat still waits for its whole transcript.
    pub(crate) fn remote_transcript_pending(&self, id: ThreadId) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            !remote.full.contains(&id)
                && (remote.partial_transcripts.contains_key(&id)
                    || self.chat.thread(id).is_some_and(|thread| {
                        !thread.messages.is_empty() || thread.active_segment.is_some()
                    }))
        })
    }

    /// What the window should show of its settings, once per change.
    pub(crate) fn take_server_settings(&mut self) -> Option<ServerSettings> {
        self.remote.as_mut()?.server_settings.take()
    }

    /// Applies what the link brought. Returns whether anything changed.
    pub(super) fn pump_remote(&mut self) -> bool {
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        if let Some(selected) = self.chat.selection {
            remote.kept.retain(|id| *id != selected);
            remote.kept.insert(0, selected);
        }
        remote.kept.retain(|id| self.chat.thread(*id).is_some());
        remote.kept.truncate(self.ui.kept_chats.max(1));
        let open = remote
            .kept
            .iter()
            .filter(|id| !remote.restart.contains(id))
            .copied()
            .collect::<Vec<_>>();
        // While the connection is lost the changes wait for it.
        if remote.lost.is_none() && !remote.ui_keys.is_empty() {
            let keys = std::mem::take(&mut remote.ui_keys).into_iter().collect();
            let settings = self.ui.clone();
            let _ = self.forward_value(Command::SetUiSettings { settings, keys: Some(keys) });
        }
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        let events = remote.link.poll(&open);
        let mut changed = std::mem::take(&mut remote.changed);
        for event in events {
            changed |= self.apply_link_event(event);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    fn apply_link_event(&mut self, event: LinkEvent) -> bool {
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        match event {
            LinkEvent::Connected(hello) => {
                remote.hello = Some(*hello);
                remote.lost = None;
                true
            }
            LinkEvent::Lost(reason) => {
                remote.lost = Some(reason);
                true
            }
            LinkEvent::Sync(reply) => self.apply_sync(reply, false),
        }
    }

    /// Applies a sync reply. `own` marks the reply to this window's command:
    /// a chat that the command selected, such as a new one, is selected here.
    /// Other changes of the server's selection stay with the server.
    fn apply_sync(&mut self, reply: SyncReply, own: bool) -> bool {
        if reply.exiting
            && let Some(remote) = self.remote.as_mut()
            && !remote.exiting
        {
            remote.exiting = true;
            remote.changed = true;
        }
        if reply.is_empty() {
            return false;
        }
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        if reply.full {
            self.chat.threads.clear();
            self.transcript_revisions.clear();
            remote.full.clear();
            remote.starts.clear();
            remote.partial_transcripts.clear();
            remote.views.clear();
            remote.restart.clear();
            remote.shown_diff_sent = false;
        }
        for thread in reply.threads {
            let id = thread.id;
            if !thread.messages.is_empty() {
                // The server sent a tail, so it no longer counts the chat open.
                // Without one it never saw the chat closed and sends it no more.
                remote.full.remove(&id);
                remote.starts.remove(&id);
                remote.restart.remove(&id);
                remote.partial_transcripts.remove(&id);
            }
            match self.chat.index_of(id) {
                Some(index) => {
                    let slot = &mut self.chat.threads[index];
                    // Open chat summaries omit messages. Keep the visible copy
                    // while a separate transcript is still being assembled.
                    let open = thread.messages.is_empty()
                        && (self.chat.selection == Some(id)
                            || remote.kept.contains(&id)
                            || remote.starts.contains_key(&id)
                            || remote.partial_transcripts.contains_key(&id));
                    let messages = if remote.full.contains(&id) || open {
                        std::mem::take(&mut slot.messages)
                    } else {
                        thread.messages.clone()
                    };
                    *slot = thread;
                    slot.messages = messages;
                }
                None => self.chat.threads.push(thread),
            }
        }
        for id in &reply.removed {
            if let Some(index) = self.chat.index_of(*id) {
                self.chat.threads.remove(index);
            }
            remote.full.remove(id);
            remote.starts.remove(id);
            remote.partial_transcripts.remove(id);
            remote.views.remove(id);
            self.transcript_revisions.remove(id);
        }
        if let Some(order) = reply.order {
            let position = order
                .iter()
                .enumerate()
                .map(|(index, id)| (*id, index))
                .collect::<HashMap<_, _>>();
            self.chat
                .threads
                .sort_by_key(|thread| position.get(&thread.id).copied().unwrap_or(usize::MAX));
        }
        // A new connection brings the server's selection; a window that already
        // shows a chat stays on it.
        if let Some(selection) = reply.selection
            && (own || (reply.full && self.chat.selection.is_none()))
        {
            self.chat.selection = selection;
        }
        if let Some((number, id)) = reply.show {
            if remote.show_seen.is_some_and(|seen| seen != number) && self.chat.thread(id).is_some() {
                self.chat.selection = Some(id);
            }
            remote.show_seen = Some(number);
        }
        if self.chat.selection.is_some_and(|id| self.chat.thread(id).is_none()) {
            self.chat.selection = self.chat.threads.first().map(|thread| thread.id);
        }
        let mut changed_rows = Vec::new();
        for delta in reply.transcripts {
            let Some(thread) = self.chat.thread_mut(delta.thread) else {
                continue;
            };
            let partial = remote.partial_transcripts.remove(&delta.thread);
            let count = delta.messages.len();
            // The server's message that the window's copy starts with.
            let start = match delta.part {
                None => Some(0),
                Some(TranscriptPart::Newest) => Some(delta.from),
                Some(TranscriptPart::Older | TranscriptPart::Change) => {
                    remote.starts.get(&delta.thread).copied()
                }
            };
            let held = partial.as_ref().unwrap_or(&thread.messages).len();
            let fits = start.is_some_and(|start| match delta.part {
                Some(TranscriptPart::Newest) => true,
                Some(TranscriptPart::Older) => partial.is_none() && delta.from + count == start,
                None | Some(TranscriptPart::Change) => delta.from >= start && delta.from - start <= held,
            });
            let (true, Some(start)) = (fits, start) else {
                remote.full.remove(&delta.thread);
                remote.restart.insert(delta.thread);
                continue;
            };
            let mut new_rows = 0..0;
            match delta.part {
                Some(TranscriptPart::Newest) => {
                    thread.messages = delta.messages;
                    remote.starts.insert(delta.thread, start);
                    new_rows = 0..count;
                }
                Some(TranscriptPart::Older) => {
                    thread.messages.splice(0..0, delta.messages);
                    remote.starts.insert(delta.thread, delta.from);
                    new_rows = 0..count;
                }
                None | Some(TranscriptPart::Change) => {
                    let at = delta.from - start;
                    // A change that does not reach the end waits for the rest,
                    // so the end of the chat stays on screen.
                    let waits = match delta.part {
                        None => !delta.complete,
                        _ => delta.from + count < delta.len,
                    };
                    if waits {
                        let mut messages = partial.unwrap_or_else(|| thread.messages[..at].to_vec());
                        messages.truncate(at);
                        messages.extend(delta.messages);
                        remote.partial_transcripts.insert(delta.thread, messages);
                        remote.full.remove(&delta.thread);
                        continue;
                    }
                    let changed_from = if let Some(partial) = partial {
                        thread.messages = partial;
                        0
                    } else {
                        at
                    };
                    thread.messages.truncate(at);
                    thread.messages.extend(delta.messages);
                    new_rows = changed_from..thread.messages.len();
                }
            }
            changed_rows.extend(
                thread.messages[new_rows].iter().map(|message| (delta.thread, message.id)),
            );
            if delta.complete {
                remote.full.insert(delta.thread);
            } else {
                remote.full.remove(&delta.thread);
            }
        }
        for (id, view) in reply.views {
            remote.views.insert(id, view);
        }
        if let Some(settings) = reply.settings {
            self.agents = settings.agents;
            let max_subagents = self.policy.max_subagents;
            self.policy = settings.policy;
            if self.policy.max_subagents != max_subagents {
                remote.server_settings.get_or_insert(ServerSettings::Changed);
            }
            self.skills = settings.skills;
            self.managed = settings.managed;
            self.managed_root = settings.managed_root;
            self.chat.ids = settings.ids;
            self.project_settings = match (settings.projects, settings.projects_error) {
                (Some(mut projects), _) => {
                    projects.git = settings.project_git;
                    Ok(projects)
                }
                (None, Some(error)) => Err(error),
                (None, None) => Ok(Default::default()),
            };
            self.aliases.store = crate::aliases::AliasStore::mirror(settings.aliases);
            self.issues.mirror_settings(settings.issue_settings);
            remote.mcp = match (settings.mcp, settings.mcp_error) {
                (Some(registry), _) => Ok(registry),
                (None, error) => Err(error.unwrap_or_default()),
            };
            let revisions = (settings.issues_revision, settings.mcp_revision, settings.storage_revision);
            if remote.revisions != Some(revisions) {
                let (issues, mcp, storage) = remote.revisions.unwrap_or_default();
                if revisions.0 != issues || remote.revisions.is_none() {
                    self.issues_revision = self.issues_revision.wrapping_add(1);
                }
                if revisions.1 != mcp || remote.revisions.is_none() {
                    self.mcp_revision = self.mcp_revision.wrapping_add(1);
                }
                if revisions.2 != storage {
                    self.storage.forget_reads();
                }
                remote.revisions = Some(revisions);
            }
            if let Some(ui) = settings.ui {
                let pending = remote.ui_keys.iter().map(String::as_str);
                let merged = match remote.ui_api_seen {
                    // The first settings of a server are the window's start.
                    None => take_keys(&ui, &self.ui, pending),
                    Some(seen) => {
                        let mut merged = ui.clone().keeping_view_of(&self.ui);
                        // The API may set what a window looks at, too.
                        if seen != settings.ui_api.0 {
                            merged = take_keys(&merged, &ui, settings.ui_api.1.iter().map(String::as_str));
                        }
                        take_keys(&merged, &self.ui, pending)
                    }
                };
                if remote.ui_api_seen.is_none() {
                    remote.server_settings = Some(ServerSettings::First);
                } else if merged != self.ui {
                    remote.server_settings.get_or_insert(ServerSettings::Changed);
                }
                self.ui = merged;
                remote.ui_api_seen = Some(settings.ui_api.0);
            }
            if remote.local {
                self.voice = settings.voice;
            }
        }
        if let Some(worktrees) = reply.worktrees {
            remote.worktrees = *worktrees;
        }
        if let Some(global) = reply.global {
            self.workspace_problem = global.workspace_problem.clone();
            self.import = global.import.clone();
            remote.global = *global;
        }
        if let Some(scripts) = reply.scripts {
            self.script_runs.mirror(&scripts);
            self.script_failures = scripts.failures.iter().cloned().collect();
            let lists = Some((scripts.entries, scripts.load_error));
            if remote.scripts != lists {
                remote.scripts = lists;
                self.script_revision = self.script_revision.wrapping_add(1);
            }
        }
        if let Some(diffs) = reply.diffs {
            self.diffs = diffs.diffs.into_iter().collect();
            self.diff_folders = diffs.folders.into_iter().collect();
            self.open_diff = diffs.open;
        }
        for (thread, message) in changed_rows {
            self.note_transcript_change(thread, message);
        }
        true
    }

    /// Runs `command` on the server when this is a window's replica. `None`
    /// on the server itself, where the caller goes on with the local action.
    fn forward_value(&mut self, command: Command) -> Option<Result<Value, String>> {
        let remote = self.remote.as_mut()?;
        let (events, reply) = remote.link.command(&command);
        let mut changed = false;
        for event in events {
            changed |= self.apply_link_event(event);
        }
        let result = match reply {
            Ok(reply) => {
                changed |= self.apply_sync(reply.sync, true);
                reply.result
            }
            Err(error) => Err(error),
        };
        // The next poll reports what came with the reply, so the window
        // repaints also when the command came from a timer, not the user.
        if changed && let Some(remote) = self.remote.as_mut() {
            remote.changed = true;
        }
        self.revision = self.revision.wrapping_add(1);
        Some(result)
    }

    pub(super) fn forward<T: DeserializeOwned>(&mut self, command: Command) -> Option<Result<T, String>> {
        self.forward_value(command).map(|result| {
            result.and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))
        })
    }

    /// Forwards a command whose result the window does not need.
    pub(super) fn forward_unit(&mut self, command: Command) -> bool {
        match self.forward_value(command) {
            Some(Err(error)) => {
                eprintln!("[server] {error}");
                true
            }
            Some(Ok(_)) => true,
            None => false,
        }
    }

    pub(super) fn forward_bool(&mut self, command: Command) -> Option<bool> {
        self.forward::<bool>(command).map(|result| result.unwrap_or(false))
    }

    /// What a window shows about one chat that depends on live agents.
    pub(crate) fn thread_view(&self, id: ThreadId, registry: Option<&crate::mcp::connections::Connections>) -> ThreadView {
        let steerable = self
            .chat
            .thread(id)
            .map(|thread| {
                thread
                    .queue
                    .iter()
                    .filter(|entry| self.can_steer(id, entry.id))
                    .map(|entry| entry.id)
                    .collect()
            })
            .unwrap_or_default();
        let steer_waiting = self
            .chat
            .thread(id)
            .map(|thread| {
                thread
                    .queue
                    .iter()
                    .filter(|entry| self.steer_waiting(id, entry.id))
                    .map(|entry| entry.id)
                    .collect()
            })
            .unwrap_or_default();
        ThreadView {
            state: self.thread_state(id).into(),
            activity: self.chat_activity(id).into(),
            working: self.working_phrase(id).into(),
            compact_error: self.compact_error(id).map(Into::into),
            config: self.session_config(id),
            permission: self.permission_for(id),
            notice: self.connection_notice(id).map(Into::into),
            sign_in_required: self.chat_sign_in_required(id),
            cli_pending: self.cli_change_pending(id),
            cli_error: self.cli_change_error(id).map(Into::into),
            job_note: self.job_note(id),
            transcript_loading: self.transcript_loading(id),
            needs_history: self.transcript_needs_history(id),
            steerable,
            steer_waiting,
            live_requests: self
                .permissions
                .iter()
                .filter(|pending| pending.view.thread == id)
                .filter_map(|pending| pending.request_id.clone())
                .collect(),
            advertised_skills: self.advertised_skills(id).to_vec(),
            mcp_pending: registry.is_some_and(|registry| self.mcp_changes_pending(id, registry)),
        }
    }

    fn global_view(&self, approvals: &Value) -> GlobalView {
        let mut agents = self.agents.ids().collect::<Vec<_>>();
        for spec in agents::SPECS {
            if !agents.contains(&spec.id) {
                agents.push(spec.id);
            }
        }
        GlobalView {
            workspace_problem: self.workspace_problem.clone(),
            import: self.import.clone(),
            managed: agents
                .into_iter()
                .map(|agent| {
                    let status = self.managed_status(agent);
                    let usable = status.check.as_ref().is_some_and(|check| check.usable);
                    (agent, status, usable)
                })
                .collect(),
            connectors_needing_sign_in: self.agents.ids().filter(|id| self.connector_sign_in_required(*id)).collect(),
            updates: self.updates_mirror(),
            startup_error: self.startup_error.clone(),
            profile: self.profile_dir().map(Path::to_path_buf).unwrap_or_default(),
            work_in_progress: self.work_in_progress(),
            approvals: approvals.clone(),
            import_marks: self.import_marks(),
            import_complete: self.import_batch_complete(),
        }
    }

    /// Runs one window command on the server.
    pub(crate) fn execute_remote(&mut self, command: Command) -> Result<Value, String> {
        fn ok<T: Serialize>(value: T) -> Result<Value, String> {
            serde_json::to_value(value).map_err(|error| error.to_string())
        }
        match command {
            Command::SetMaxSubagents { limit } => ok(self.set_max_subagents(limit)?),
            Command::SkillAdd { name, description, body, enabled } => {
                ok(self.skill_add(&name, &description, &body, enabled).map_err(|error| error.to_string())?)
            }
            Command::SkillEdit { name, new_name, description, body } => ok(self
                .skill_edit(&name, new_name.as_deref(), description.as_deref(), body.as_deref())
                .map_err(|error| error.to_string())?),
            Command::SkillSetEnabled { name, enabled } => {
                ok(self.skill_set_enabled(&name, enabled).map_err(|error| error.to_string())?)
            }
            Command::SkillRemove { name } => ok(self.skill_remove(&name).map_err(|error| error.to_string())?),
            Command::Compact { thread } => ok(self.compact(thread)?),
            Command::RefreshSelectedDiff => ok(self.refresh_selected_diff()),
            Command::SetWorkspace { thread, workspace } => ok(self.set_workspace(thread, workspace)?),
            Command::ResolvePermission { id, choice } => ok(self
                .resolve_permission_for(id, choice, "desktop")
                .map_err(|error| error.to_string())?),
            Command::SetConnectorSignInRequired { agent, required } => {
                self.set_connector_sign_in_required(agent, required);
                ok(())
            }
            Command::DismissConnectionNotice { thread } => ok(self.dismiss_connection_notice(thread)),
            Command::ReportConnectError { thread, error } => {
                self.report_connect_error(thread, &error);
                ok(())
            }
            Command::CreateThread { agent, workspace } => ok(self.create_thread(agent, workspace)),
            Command::Select { thread } => ok(self.select(thread)),
            Command::Rename { thread, title } => ok(self.rename(thread, title)),
            Command::EditThread { thread, title, agent, carry_context } => {
                ok(self.edit_thread(thread, title, agent, carry_context)?)
            }
            Command::ClearCliChangeError { thread } => {
                self.clear_cli_change_error(thread);
                ok(())
            }
            Command::Connect { thread } => ok(self.connect(thread)?),
            Command::Fork { parent, title, agent, anchor } => ok(self.fork(parent, title, agent, anchor)?),
            Command::Delete { thread } => ok(self.delete_checked(thread)?),
            Command::MoveThread { thread, spot } => ok(self.move_thread(thread, spot)?),
            Command::SendWithAttachments { thread, text, attachments, child, steer } => {
                // Only an older window asks to steer: its Ctrl+Enter.
                let into_turn = steer && self.steering_blocker(thread).is_none();
                let sent = if child {
                    self.send_child_from_user_with_attachments(thread, text, attachments)
                } else {
                    self.send_with_attachments(thread, text, attachments)
                };
                let sent = sent.map_err(|error| error.to_string())?;
                if sent && into_turn {
                    self.steer_queue(thread);
                }
                ok(sent)
            }
            Command::Send { thread, text } => ok(self.send(thread, text)),
            Command::Stop { thread } => ok(self.stop_checked(thread)?),
            Command::SendNow { thread, entry } => ok(self.send_now(thread, entry)),
            Command::EditQueue { thread, entry, text } => ok(self.edit_queue(thread, entry, text)),
            Command::RemoveQueue { thread, entry } => ok(self.remove_queue(thread, entry)),
            Command::Steer { thread, entry } => ok(self.steer(thread, entry)),
            Command::SteerQueue { thread } => ok(self.steer_queue(thread)),
            Command::SendAll { thread, text, attachments, child } => ok(self
                .send_all(thread, text.map(|text| (text, attachments)), child)
                .map_err(|error| error.to_string())?),
            Command::HoldQueue { hold } => {
                self.hold_queue(None, hold);
                ok(())
            }
            Command::ToggleImportSelection { index } => ok(self.toggle_import_selection(index)),
            Command::ToggleAllImportSelection => {
                self.toggle_all_import_selection();
                ok(())
            }
            Command::ImportSelected => ok(self.import_selected()),
            Command::StartManagedInstall { agent } => ok(self.start_managed_install(agent)?),
            Command::CancelManagedInstall { agent } => ok(self.cancel_managed_install(agent)?),
            Command::Configure { thread, option, selection, user } => ok(if user {
                self.configure_from_user(thread, &option, selection)
            } else {
                self.configure(thread, &option, selection)
            }),
            Command::RefreshDiff { thread } => ok(self.refresh_diff(thread)),
            Command::NoteWorkspaceChange { thread } => ok(self.note_workspace_change(thread)),
            Command::ExpectOutsideChanges => {
                self.expect_outside_changes();
                ok(())
            }
            Command::ShowDiff { thread } => ok(self.show_diff(thread)),
            Command::CheckWorktrees => {
                self.check_worktrees();
                ok(())
            }
            Command::DownloadAdapterUpdate { agent } => {
                self.download_adapter_update(agent);
                ok(())
            }
            Command::DownloadAdapterUpdates => {
                self.download_adapter_updates();
                ok(())
            }
            Command::DismissAdapterUpdates => {
                self.dismiss_adapter_updates();
                ok(())
            }
            Command::CancelAdapterUpdates => {
                self.cancel_adapter_updates();
                ok(())
            }
            Command::RefreshAdapterUpdates => {
                self.refresh_adapter_updates();
                ok(())
            }
            Command::StopJobs { thread } => {
                self.stop_jobs(thread);
                ok(())
            }
            Command::CreateConnector { template, name } => {
                let template = crate::agents::ConnectorTemplate::from_key(&template)
                    .ok_or_else(|| format!("unknown connector template {template}"))?;
                ok(self.create_connector(template, name)?)
            }
            Command::UpsertAgentSetting { setting } => {
                self.upsert_agent_setting(setting);
                ok(())
            }
            Command::RemoveConnector { agent } => ok(self.remove_connector(agent)),
            Command::DismissWorkspaceProblem => {
                self.dismiss_workspace_problem();
                ok(())
            }
            Command::RelocateWorkspace { workspace } => ok(self.relocate_workspace(workspace)?),
            Command::StartImport { agent, workspace } => ok(self.start_import_in(agent, workspace)),
            Command::ImportMore => ok(self.import_more()),
            Command::SelectImport { index } => ok(self.select_import(index)?),
            Command::CloseImport => {
                self.close_import();
                ok(())
            }
            Command::ApprovalDecide { .. } | Command::ApprovalRevoke { .. } => {
                Err("approvals are decided by the server's API".into())
            }
            Command::RunScript { workspace, mut entry, values } => {
                // The window opens terminal runs on its own machine.
                entry.script.run_in_terminal = false;
                ok(self.run_script(&workspace, &entry, &values)?)
            }
            Command::StopScriptRun { id } => ok(self.stop_script_run(&id)?),
            Command::DismissScriptFailure { id } => {
                self.dismiss_script_failure(&id);
                ok(())
            }
            Command::SetUiSettings { settings, keys } => {
                let settings = match keys {
                    Some(keys) => take_keys(&self.ui, &settings, keys.iter().map(String::as_str)),
                    None => settings,
                };
                ok(self.set_ui_settings(settings))
            }
            Command::SetVoiceSettings { settings } => ok(self.set_voice_settings(settings)),
            Command::ReplaceSettings { scope, settings } => ok(self.update_settings(&scope, |owned| {
                *owned = settings;
                Ok(())
            })?),
            Command::SetProjectGitSettings { workspace, settings } => {
                ok(self.set_project_git_settings(&workspace, settings)?)
            }
            Command::RemoveAliases { project, names } => {
                ok(self.remove_aliases(&project, |alias| names.contains(&alias.name))?)
            }
            Command::RefreshAliases => {
                self.refresh_aliases();
                ok(())
            }
            Command::SaveMcp { id, input } => ok(self.save_mcp_connection(id.as_deref(), input, true)?),
            Command::RemoveMcp { id } => ok(self.remove_mcp_connection(&id, true)?),
            Command::AssignMcp { thread, id, enabled } => ok(self.assign_mcp_connection(thread, &id, enabled)?),
            Command::ApplyMcp { thread } => ok(self.apply_mcp_connections(thread)?),
            Command::SaveSetup { project, setup, old } => {
                let saved = self.save_setup(&project, &setup, &old);
                self.storage_changed();
                ok(saved?)
            }
            Command::RemoveSetup { project, name } => {
                let removed = self.remove_setup(&project, &name);
                self.storage_changed();
                ok(removed?)
            }
            Command::RemoveWorktree { project, name, accepted } => {
                ok(self.remove_worktree(&project, &name, accepted)?)
            }
            Command::CleanWorktrees { project, days, remove } => ok(self.clean_worktrees(&project, days, remove)?),
            Command::ChangeIssueForUser { project, id, change } => {
                ok(self.change_issue_for_user(&project, id, &change)?)
            }
            Command::ReplyForUser { project, id, entry, ask, files } => {
                ok(self.reply_for_user_with_files(&project, id, entry, ask, &files)?)
            }
            Command::WatchDiff { thread } => {
                self.open_diff(thread);
                ok(())
            }
        }
    }

    /// The worktrees of every project, for windows.
    pub(crate) fn worktrees_mirror(&self) -> WorktreesMirror {
        WorktreesMirror {
            rows: self
                .worktrees()
                .map(|list| list.all().into_iter().map(|(project, row)| {
                    let live = row.live();
                    (project, row, live)
                }).collect())
                .unwrap_or_default(),
            cleaning: self.worktrees().map(|list| list.cleanings()).unwrap_or_default(),
            checking: self.checking_worktrees(),
        }
    }
}

/// The fields of two settings that differ.
pub(super) fn changed_keys(old: &UiSettings, new: &UiSettings) -> Vec<String> {
    let (Ok(Value::Object(old)), Ok(Value::Object(new))) = (serde_json::to_value(old), serde_json::to_value(new))
    else {
        return Vec::new();
    };
    // An empty field may be left out, so both sides name the fields.
    old.keys()
        .chain(new.keys().filter(|key| !old.contains_key(*key)))
        .filter(|key| old.get(*key) != new.get(*key))
        .cloned()
        .collect()
}

/// `keys` of `from`, the rest of `base`.
fn take_keys<'a>(base: &UiSettings, from: &UiSettings, keys: impl IntoIterator<Item = &'a str>) -> UiSettings {
    let (Ok(mut base_value), Ok(from_value)) = (serde_json::to_value(base), serde_json::to_value(from)) else {
        return base.clone();
    };
    if let (Value::Object(base_map), Value::Object(from_map)) = (&mut base_value, &from_value) {
        for key in keys {
            match from_map.get(key) {
                Some(value) => base_map.insert(key.to_owned(), value.clone()),
                None => base_map.remove(key),
            };
        }
    }
    serde_json::from_value(base_value).unwrap_or_else(|_| base.clone())
}

/// Settings that came from the server and that the window has yet to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServerSettings {
    /// The first ones of the server, the window's start.
    First,
    /// Another window or the API changed them.
    Changed,
}

#[cfg(test)]
pub(crate) fn hello_for_test() -> Hello {
    Hello {
        build: crate::build_info::BuildInfo::current(),
        protocol: crate::desktop_sync::PROTOCOL,
        oldest_window: crate::desktop_sync::OLDEST_WINDOW,
        ui: None,
        profile: PathBuf::new(),
        work_in_progress: 0,
        executable: None,
    }
}

impl Controller {
    pub(super) fn fwd<T: DeserializeOwned>(&mut self, command: Command) -> Result<T, String> {
        self.forward(command)
            .unwrap_or_else(|| Err("this window has no server".into()))
    }

    pub(super) fn fwd_bool(&mut self, command: Command) -> bool {
        self.forward_bool(command).unwrap_or(false)
    }

    pub(super) fn fwd_unit(&mut self, command: Command) {
        let _ = self.forward_unit(command);
    }

    /// Attachments as the server can open them. Files of this machine go to a
    /// server on another machine first; files of that server stay as they are.
    pub(super) fn remote_attachments(
        &self,
        attachments: Vec<crate::domain::Attachment>,
    ) -> Result<Vec<crate::domain::Attachment>, SendRejection> {
        let Some(calls) = self.remote.as_ref().filter(|remote| !remote.local).and_then(|remote| remote.calls.clone())
        else {
            return Ok(attachments);
        };
        attachments
            .into_iter()
            .map(|mut attachment| {
                if let crate::domain::AttachmentContent::File(path) = &attachment.content {
                    let uploaded = crate::server_files::upload_path(&calls, path).map_err(|error| {
                        SendRejection::StoreFailed(format!("{} could not go to the server: {error}", path.display()))
                    })?;
                    attachment.content = crate::domain::AttachmentContent::File(uploaded);
                }
                Ok(attachment)
            })
            .collect()
    }
}

impl Remote {
    pub(super) fn live_request(&self, request_id: &str) -> bool {
        self.views
            .values()
            .any(|view| view.live_requests.iter().any(|id| id == request_id))
    }
}

impl GlobalView {
    #[must_use]
    pub fn managed_status(&self, agent: AgentId) -> ManagedStatus {
        self.managed
            .iter()
            .find(|(id, _, _)| *id == agent)
            .map(|(_, status, usable)| {
                let mut status = status.clone();
                if let Some(check) = status.check.as_mut() {
                    check.usable = *usable;
                }
                status
            })
            .unwrap_or_else(|| ManagedStatus::idle(agent))
    }
}

impl Controller {
    /// Runs a server action of the window, such as an approval decision.
    pub(crate) fn forward_server_action(&mut self, command: Command) -> Result<(), String> {
        self.fwd::<Value>(command).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{MessageId, MessageKind};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// The server and its sync in one process, without a socket.
    struct MemoryLink {
        server: Rc<RefCell<Controller>>,
        mirror: MirrorCache,
        open: Vec<ThreadId>,
        connected: bool,
        /// A sync is in flight, so a poll sends none, as with the real link.
        busy: Rc<Cell<bool>>,
    }

    impl RemoteLink for MemoryLink {
        fn command(&mut self, command: &Command) -> (Vec<LinkEvent>, Result<CommandReply, String>) {
            let mut server = self.server.borrow_mut();
            let result = server.execute_remote(command.clone());
            // While a sync is in flight, a command reply brings no changes.
            let sync = match self.busy.get() {
                true => SyncReply::default(),
                false => self.mirror.sync(&server, &self.open, &Value::Null),
            };
            (Vec::new(), Ok(CommandReply { result, sync }))
        }

        fn poll(&mut self, open: &[ThreadId]) -> Vec<LinkEvent> {
            let mut events = Vec::new();
            if !self.connected {
                self.connected = true;
                events.push(LinkEvent::Connected(Box::new(hello_for_test())));
            }
            if self.busy.get() {
                return events;
            }
            self.open = open.to_vec();
            let reply = self.mirror.sync(&self.server.borrow(), open, &Value::Null);
            if !reply.is_empty() {
                events.push(LinkEvent::Sync(reply));
            }
            events
        }
    }

    /// What the server keeps for a window of this build.
    fn newest_first_mirror() -> MirrorCache {
        MirrorCache { newest_first: true, ..MirrorCache::default() }
    }

    fn pair() -> (Rc<RefCell<Controller>>, Controller) {
        pair_with_busy_link(Rc::default())
    }

    fn pair_with_busy_link(busy: Rc<Cell<bool>>) -> (Rc<RefCell<Controller>>, Controller) {
        let launch: LaunchProvider = Arc::new(|_| Err(LaunchError::Disabled));
        let server = Rc::new(RefCell::new(Controller::new(
            None,
            PersistedState::empty(UiSettings::default()),
            None,
            launch,
        )));
        let link = MemoryLink { server: server.clone(), mirror: newest_first_mirror(), open: Vec::new(), connected: false, busy };
        let mut window = Controller::remote(Box::new(link), UiSettings::default(), VoiceSettings::default(), true, None);
        window.poll();
        (server, window)
    }

    #[test]
    fn a_window_holds_and_sends_the_queue_through_its_server() {
        let (server, mut window) = pair();
        let agent = server
            .borrow_mut()
            .create_connector(crate::agents::ConnectorTemplate::Codex, "Fixture".into())
            .unwrap();
        window.poll();
        let chat = window.create_thread(agent, "/tmp/steer");
        let commands = {
            let mut server = server.borrow_mut();
            let segment = crate::app::controller::tests::bound_segment(&mut server, chat);
            let commands = crate::app::controller::tests::attach_worker(&mut server, segment);
            assert!(server.send_checked(chat, "task").unwrap());
            commands
        };
        assert!(window.send(chat, "queued"));
        let entry = window.thread(chat).unwrap().queue[0].id;
        window.hold_queue(None, Some((chat, entry)));
        assert!(server.borrow().thread(chat).unwrap().held.contains(&entry));
        window.hold_queue(None, None);
        assert!(server.borrow().thread(chat).unwrap().held.is_empty());

        assert!(window.send_all(chat, Some(("typed".into(), Vec::new())), false).unwrap());
        assert_eq!(server.borrow().thread(chat).unwrap().send_together.len(), 2);
        let cancels = commands.try_iter().filter(|command| matches!(command, WorkerCommand::Cancel));
        assert_eq!(cancels.count(), 1);
    }

    fn keep_chats(window: &mut Controller, count: usize) {
        let mut settings = window.ui_settings().clone();
        settings.kept_chats = count;
        window.set_ui_settings(settings);
    }

    fn add_messages(server: &Rc<RefCell<Controller>>, thread: ThreadId, count: u64) {
        let mut server = server.borrow_mut();
        let messages = &mut server.chat.thread_mut(thread).unwrap().messages;
        for index in 0..count {
            messages.push(Message::new(MessageId::new(100 + index), None, MessageKind::Agent, format!("message {index}")));
        }
        server.touch();
    }

    /// A further window of a server that `pair` made.
    fn another_window(server: &Rc<RefCell<Controller>>) -> Controller {
        let link = MemoryLink {
            server: server.clone(),
            mirror: newest_first_mirror(),
            open: Vec::new(),
            connected: false,
            busy: Rc::default(),
        };
        let mut window = Controller::remote(Box::new(link), UiSettings::default(), VoiceSettings::default(), true, None);
        window.poll();
        window
    }

    fn change(window: &mut Controller, edit: impl FnOnce(&mut UiSettings)) {
        let mut settings = window.ui_settings().clone();
        edit(&mut settings);
        window.set_ui_settings(settings);
        window.poll();
    }

    #[test]
    fn windows_share_settings_and_each_keeps_its_own_view() {
        let (server, mut first) = pair();
        let mut second = another_window(&server);
        assert_eq!(second.take_server_settings(), Some(ServerSettings::First));

        change(&mut second, |ui| {
            ui.sidebar_width = 333.;
            ui.right_tab = 0;
        });
        change(&mut first, |ui| ui.sidebar_visible = false);
        change(&mut first, |ui| {
            ui.theme = "daylight".into();
            ui.right_visible = false;
            ui.collapsed_thread_groups.insert("/tmp/project".into());
            ui.shortcuts.insert("send".into(), "Ctrl+Return".into());
        });
        first.set_max_subagents(12).unwrap();
        second.poll();

        assert_eq!(second.take_server_settings(), Some(ServerSettings::Changed));
        let ui = second.ui_settings();
        assert_eq!(ui.theme, "daylight");
        assert_eq!(ui.shortcuts.len(), 1);
        assert_eq!(second.max_subagents(), 12);
        assert_eq!((ui.sidebar_width, ui.right_tab, ui.right_visible), (333., 0, true));
        assert!(ui.sidebar_visible);
        assert!(ui.collapsed_thread_groups.is_empty());

        // Shortcuts back to the defaults are a change too.
        change(&mut second, |ui| ui.shortcuts.clear());
        first.poll();
        assert!(first.ui_settings().shortcuts.is_empty());
        assert!(!first.ui_settings().right_visible);
        assert_eq!(first.ui_settings().sidebar_width, UiSettings::default().sidebar_width);
    }

    #[test]
    fn a_window_that_missed_a_change_does_not_undo_it() {
        let (server, mut first) = pair();
        let mut second = another_window(&server);
        change(&mut first, |ui| ui.theme = "daylight".into());

        // The second window has not synced since, and hides its panel.
        assert_eq!(second.ui_settings().theme, "midnight");
        change(&mut second, |ui| ui.right_visible = false);
        second.set_max_subagents(second.max_subagents()).unwrap();

        let server = server.borrow();
        assert_eq!(server.ui_settings().theme, "daylight");
        assert!(!server.ui_settings().right_visible);
        assert_eq!(second.ui_settings().theme, "daylight");
    }

    #[test]
    fn a_new_connection_leaves_a_window_on_its_chat() {
        let (server, mut first) = pair();
        let mine = first.create_thread(AgentId::OpenCode, "/tmp/mine");
        let mut second = another_window(&server);
        let theirs = second.create_thread(AgentId::OpenCode, "/tmp/theirs");
        first.poll();
        assert!(first.select(mine));
        assert!(second.select(theirs));

        let full = MirrorCache::default().sync(&server.borrow(), &[], &Value::Null);
        assert!(full.full);
        first.apply_sync(full, false);
        assert_eq!(first.selection(), Some(mine));
    }

    #[test]
    fn a_window_reads_its_writes_and_gets_whole_transcripts_only_for_open_chats() {
        let (server, mut window) = pair();
        assert!(window.remote_hello().is_some());
        let first = window.create_thread(AgentId::OpenCode, "/tmp/first");
        assert!(window.thread(first).is_some(), "the command's sync brings the new chat");
        add_messages(&server, first, 10);
        let second = window.create_thread(AgentId::OpenCode, "/tmp/second");
        window.poll();
        assert_eq!(window.selection(), Some(second));
        let tail = &window.thread(first).unwrap().messages;
        assert_eq!(tail.len(), TAIL_MESSAGES, "a chat that is not open has only its last messages");
        assert_eq!(tail.last().unwrap().text, "message 9");

        assert!(window.select(first));
        window.poll();
        window.poll();
        let messages = &window.thread(first).unwrap().messages;
        assert_eq!(messages.len(), 10, "an open chat gets its whole transcript");
        assert_eq!(server.borrow().selection(), Some(second), "each window keeps its own selection");

        assert!(window.delete(second));
        window.poll();
        assert!(window.thread(second).is_none());
        assert!(server.borrow().thread(second).is_none());
    }

    /// A chat whose history takes two syncs, and another chat that is selected.
    #[cfg(feature = "desktop")]
    fn long_history(
        server: &Rc<RefCell<Controller>>,
        window: &mut Controller,
        last: String,
    ) -> ThreadId {
        use crate::domain::{ToolState, ToolStatus};

        let long = window.create_thread(AgentId::OpenCode, ".");
        {
            let mut server = server.borrow_mut();
            let mut tool = Message::new(MessageId::new(1), None, MessageKind::Tool, String::new());
            tool.tool = Some(ToolState {
                title: "Earlier command".into(),
                status: ToolStatus::Completed,
                raw_input: None,
                raw_output: Some("x".repeat(TRANSCRIPT_BUDGET)),
            });
            let mut messages = vec![tool];
            messages.extend((2..=5).map(|id| {
                let text = if id == 5 { last.clone() } else { format!("Reply {id}") };
                Message::new(MessageId::new(id), None, MessageKind::Agent, text)
            }));
            server.test_seed_transcript(long, messages);
            server.touch();
        }
        window.create_thread(AgentId::OpenCode, ".");
        window.poll();
        long
    }

    /// Runs frames, in which the window's poll timer brings the history, and
    /// checks after each one that the latest message ends at the bottom of the
    /// message area. The loader shows above it until the chat has loaded.
    #[cfg(feature = "desktop")]
    fn load_with_the_latest_message_at_the_bottom(ui: &crate::ui::AppWindow) {
        use i_slint_backend_testing::ElementHandle;
        use slint::Model;

        assert!(ui.get_transcript_loading());
        for frame in 0..40 {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(8));
            let view = ElementHandle::find_by_element_id(ui, "ChatPane::transcript")
                .next()
                .unwrap();
            let bottom = view.absolute_position().y + view.size().height;
            let end = view
                .query_descendants()
                .match_type_name("TranscriptRow")
                .find_all()
                .iter()
                .map(|row| row.absolute_position().y + row.size().height)
                .fold(f32::MIN, f32::max);
            assert!((end - bottom).abs() < 1., "frame {frame}: ends at {end}, view at {bottom}");
            let loading = ui.get_transcript_loading();
            let items = ui.get_items().iter().map(|item| item.id.to_string()).collect::<Vec<_>>();
            // The cached tail, then the newest part, then the older one.
            let first = if !loading { 1 } else if items.len() > 3 { 2 } else { 3 };
            assert_eq!(items, (first..=5).map(|id| format!("message-{id}")).collect::<Vec<_>>());
            let loader = ElementHandle::find_by_accessible_label(ui, "Loading messages…").next();
            assert_eq!(loader.is_some(), loading, "frame {frame}");
            if let Some(loader) = loader {
                let top = loader.absolute_position().y - view.absolute_position().y;
                assert!((0. ..20.).contains(&top), "frame {frame}: loader {top} below the top");
            }
        }
        assert!(!ui.get_transcript_loading());
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn opening_a_remote_chat_keeps_the_cached_tail_at_the_bottom_until_history_arrives() {
        use crate::ui::{AppBridge, AppWindow};
        use slint::{ComponentHandle, Model, VecModel};

        i_slint_backend_testing::init_no_event_loop();
        let tall = (1..=80).map(|line| format!("Line {line}")).collect::<Vec<_>>().join("\n\n");
        for last in ["Reply 5".to_owned(), tall] {
            let (server, mut window) = pair();
            let long = long_history(&server, &mut window, last.clone()).to_string();
            let second = long_history(&server, &mut window, last).to_string();

            let ui = AppWindow::new().unwrap();
            let _bridge = AppBridge::attach(
                &ui,
                Rc::new(RefCell::new(window)),
                Rc::new(VecModel::default()),
            );
            // The chats left behind load again when they are opened.
            ui.global::<crate::ui::Settings>().set_kept_chats(1);
            ui.set_right_visible(false);
            ui.window().set_size(slint::LogicalSize::new(900., 600.));
            ui.show().unwrap();
            let row = |id: &str| {
                ui.get_threads().iter().position(|row| row.id.as_str() == id).unwrap() as i32
            };

            ui.invoke_select_thread(row(&long));
            load_with_the_latest_message_at_the_bottom(&ui);
            ui.invoke_select_thread(row(&second));
            load_with_the_latest_message_at_the_bottom(&ui);

            // The server replaced the chat left behind with its tail. Leave it
            // halfway through its history, which ends while the next one loads.
            ui.invoke_select_thread(row(&long));
            while ui.get_items().row_count() == TAIL_MESSAGES {
                i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(8));
            }
            assert!(ui.get_transcript_loading());
            ui.invoke_select_thread(row(&second));
            load_with_the_latest_message_at_the_bottom(&ui);
        }
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn going_back_to_a_kept_chat_shows_it_without_loading() {
        use crate::ui::{AppBridge, AppWindow};
        use slint::{ComponentHandle, Model, VecModel};

        i_slint_backend_testing::init_no_event_loop();
        let (server, mut window) = pair();
        let first = long_history(&server, &mut window, "Reply 5".into()).to_string();
        let second = long_history(&server, &mut window, "Reply 5".into()).to_string();
        let ui = AppWindow::new().unwrap();
        let _bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(window)), Rc::new(VecModel::default()));
        ui.set_right_visible(false);
        ui.window().set_size(slint::LogicalSize::new(900., 600.));
        ui.show().unwrap();
        for id in [&first, &second] {
            let row = ui.get_threads().iter().position(|row| row.id.as_str() == id).unwrap();
            ui.invoke_select_thread(row as i32);
            load_with_the_latest_message_at_the_bottom(&ui);
        }
        let row = ui.get_threads().iter().position(|row| row.id.as_str() == first).unwrap();
        ui.invoke_select_thread(row as i32);
        assert!(!ui.get_transcript_loading());
        assert_eq!(ui.get_items().row_count(), 5);
    }

    /// Replies with a thought of 100 KB before every sixth, so that the history
    /// comes in several parts.
    fn several_parts(server: &Rc<RefCell<Controller>>, window: &mut Controller, count: u64) -> ThreadId {
        let long = window.create_thread(AgentId::OpenCode, ".");
        {
            let mut server = server.borrow_mut();
            let messages = (1..=count)
                .map(|id| {
                    let (kind, text) = if id % 6 == 0 {
                        (MessageKind::Thinking, format!("Thought {id}\n{}", "x".repeat(100_000)))
                    } else {
                        (MessageKind::Agent, format!("Reply {id}\n\nwith a second paragraph"))
                    };
                    Message::new(MessageId::new(id), None, kind, text)
                })
                .collect();
            server.test_seed_transcript(long, messages);
            server.touch();
        }
        window.create_thread(AgentId::OpenCode, ".");
        window.poll();
        long
    }

    fn messages_of(controller: &Controller, id: ThreadId) -> Vec<Message> {
        controller.thread(id).unwrap().messages.clone()
    }

    #[test]
    fn a_long_chat_arrives_from_the_newest_messages_back() {
        let (server, mut window) = pair();
        let long = several_parts(&server, &mut window, 300);
        let whole = messages_of(&server.borrow(), long);
        assert!(window.select(long));
        // The window shows what it has; the next sync brings the newest part.
        window.poll();
        let mut held = messages_of(&window, long);
        assert!(window.transcript_loading(long));
        assert!(held.len() > TAIL_MESSAGES && held.len() < whole.len(), "{}", held.len());
        assert!(whole.ends_with(&held), "the newest part ends with the latest message");

        let mut parts = 1;
        while window.transcript_loading(long) {
            window.poll();
            let next = messages_of(&window, long);
            assert!(next.ends_with(&held), "older messages are added above");
            assert!(next.len() > held.len());
            held = next;
            parts += 1;
        }
        assert!(parts > 2, "{parts}");
        assert_eq!(held, whole);
    }

    /// Changes on the server while older parts are still to come: at the end,
    /// in the part the window has, and before it.
    #[test]
    fn a_chat_that_changes_while_older_messages_arrive_ends_up_whole() {
        type Change = fn(&mut Vec<Message>);
        let changes: [Change; 5] = [
            |messages| messages.push(Message::new(MessageId::new(1000), None, MessageKind::Agent, "New reply".into())),
            |messages| messages[298].text = "Edited".into(),
            |messages| messages[1].text = "Edited before it was sent".into(),
            |messages| {
                messages.remove(1);
            },
            |messages| messages.truncate(100),
        ];
        for (number, change) in changes.into_iter().enumerate() {
            let (server, mut window) = pair();
            let long = several_parts(&server, &mut window, 300);
            assert!(window.select(long));
            window.poll();
            assert!(window.transcript_loading(long));
            {
                let mut server = server.borrow_mut();
                change(&mut server.chat.thread_mut(long).unwrap().messages);
                server.touch();
            }
            for _ in 0..10 {
                window.poll();
            }
            assert!(!window.transcript_loading(long), "change {number}");
            assert_eq!(messages_of(&window, long), messages_of(&server.borrow(), long), "change {number}");
        }
    }

    /// Chats with ten messages each, none of them opened yet.
    fn unopened_chats(server: &Rc<RefCell<Controller>>, window: &mut Controller, count: usize) -> Vec<ThreadId> {
        let chats = (0..count)
            .map(|_| {
                let id = window.create_thread(AgentId::OpenCode, ".");
                add_messages(server, id, 10);
                id
            })
            .collect();
        window.create_thread(AgentId::OpenCode, ".");
        window.poll();
        chats
    }

    fn open(window: &mut Controller, id: ThreadId) {
        assert!(window.select(id));
        window.poll();
        window.poll();
    }

    #[test]
    fn the_last_opened_chats_stay_loaded() {
        let (server, mut window) = pair();
        keep_chats(&mut window, 3);
        let chats = unopened_chats(&server, &mut window, 3);
        for chat in &chats {
            open(&mut window, *chat);
        }
        // All three are whole, and going back to the first loads nothing.
        for chat in &chats {
            assert_eq!(messages_of(&window, *chat).len(), 10);
        }
        assert!(window.select(chats[0]));
        assert!(!window.transcript_loading(chats[0]));
        window.poll();
        assert_eq!(messages_of(&window, chats[0]).len(), 10);

        // A fourth one takes the place of the chat opened longest ago.
        let fourth = window.create_thread(AgentId::OpenCode, ".");
        window.poll();
        window.poll();
        assert_eq!(window.selection(), Some(fourth));
        assert_eq!(messages_of(&window, chats[1]).len(), TAIL_MESSAGES);
        assert_eq!(messages_of(&window, chats[0]).len(), 10);
        assert_eq!(messages_of(&window, chats[2]).len(), 10);

        // With one, only the chat on screen stays.
        keep_chats(&mut window, 1);
        window.poll();
        window.poll();
        assert_eq!(messages_of(&window, chats[0]).len(), TAIL_MESSAGES);
        assert_eq!(messages_of(&window, chats[2]).len(), TAIL_MESSAGES);
    }

    #[test]
    fn a_kept_chat_gets_what_arrives_while_another_is_open() {
        let (server, mut window) = pair();
        let chats = unopened_chats(&server, &mut window, 2);
        open(&mut window, chats[0]);
        open(&mut window, chats[1]);
        let append = |id: u64, chat: ThreadId| {
            let mut server = server.borrow_mut();
            let message = Message::new(MessageId::new(id), None, MessageKind::Agent, "Arrived".into());
            server.chat.thread_mut(chat).unwrap().messages.push(message);
            server.touch();
        };

        append(500, chats[0]);
        window.poll();
        assert_eq!(window.selection(), Some(chats[1]));
        assert_eq!(messages_of(&window, chats[0]), messages_of(&server.borrow(), chats[0]));
        assert!(window.select(chats[0]));
        assert!(!window.transcript_loading(chats[0]));
    }

    #[test]
    fn a_chat_left_while_older_messages_arrive_loads_again() {
        let (server, mut window) = pair();
        keep_chats(&mut window, 1);
        let long = several_parts(&server, &mut window, 300);
        let other = window.selection().unwrap();
        assert!(window.select(long));
        window.poll();
        assert!(window.select(other));
        window.poll();
        assert_eq!(messages_of(&window, long).len(), TAIL_MESSAGES);
        assert!(window.select(long));
        for _ in 0..10 {
            window.poll();
        }
        assert!(!window.transcript_loading(long));
        assert_eq!(messages_of(&window, long), messages_of(&server.borrow(), long));
    }

    /// A server from before newest first sends from the first message, and the
    /// window keeps showing its cached tail until the history is complete. An
    /// older window asks a newer server for the same.
    #[test]
    fn a_long_chat_from_the_first_message_on_still_loads() {
        let (server, mut window) = pair();
        window.remote.as_mut().unwrap().link = Box::new(MemoryLink {
            server: server.clone(),
            mirror: MirrorCache::default(),
            open: Vec::new(),
            connected: true,
            busy: Rc::default(),
        });
        let long = several_parts(&server, &mut window, 300);
        assert!(window.select(long));
        window.poll();
        assert!(window.transcript_loading(long));
        assert_eq!(messages_of(&window, long).len(), TAIL_MESSAGES);
        for _ in 0..10 {
            window.poll();
        }
        assert!(!window.transcript_loading(long));
        assert_eq!(messages_of(&window, long), messages_of(&server.borrow(), long));
    }

    /// Where the row of a message starts on screen, if it is laid out.
    #[cfg(feature = "desktop")]
    fn row_top(ui: &crate::ui::AppWindow, id: &str) -> Option<f32> {
        use i_slint_core::{item_tree::ItemRc, items::SimpleText, window::WindowInner};
        use slint::ComponentHandle;

        let suffix = format!(":{id}");
        let mut found = None;
        ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants::<()>(|item| {
            if let Some(text) = item.downcast::<SimpleText>() {
                let text = text.as_pin_ref().text();
                if text.starts_with("akerflux-transcript-row:") && text.ends_with(&suffix) {
                    found = Some(item.map_to_window(item.geometry().origin).y);
                }
            }
            std::ops::ControlFlow::Continue(())
        });
        found
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn what_is_read_stays_still_while_older_messages_arrive() {
        use crate::ui::{AppBridge, AppWindow};
        use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
        use slint::platform::WindowEvent;
        use slint::{ComponentHandle, Model, VecModel};

        i_slint_backend_testing::init_no_event_loop();
        let frames = |count: usize| {
            for _ in 0..count {
                mock_elapsed_time(std::time::Duration::from_millis(8));
            }
        };
        // Somewhere in the newest part, and at its very top.
        for wheel in [300., 100_000.] {
            let busy = Rc::new(Cell::new(false));
            let (server, mut window) = pair_with_busy_link(busy.clone());
            let long = several_parts(&server, &mut window, 300).to_string();
            let ui = AppWindow::new().unwrap();
            let _bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(window)), Rc::new(VecModel::default()));
            ui.set_right_visible(false);
            ui.window().set_size(slint::LogicalSize::new(900., 600.));
            ui.show().unwrap();
            let row = ui.get_threads().iter().position(|row| row.id.as_str() == long).unwrap();
            ui.invoke_select_thread(row as i32);
            while ui.get_items().row_count() <= TAIL_MESSAGES {
                frames(1);
            }
            busy.set(true);
            frames(100);
            let view = ElementHandle::find_by_element_id(&ui, "ChatPane::transcript").next().unwrap();
            let top = view.absolute_position().y;
            let position = slint::LogicalPosition::new(view.absolute_position().x + 100., top + 100.);
            let mut scrolled = 0.;
            while scrolled < wheel && scrolled < 6000. {
                ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0., delta_y: 300. });
                scrolled += 300.;
                frames(60);
            }
            let loaded = ui.get_items().row_count();
            let (read, at) = ui
                .get_items()
                .iter()
                .filter_map(|item| row_top(&ui, &item.id).map(|y| (item.id.to_string(), y)))
                .find(|(_, y)| *y >= top)
                .expect("a row starts in view");
            let at = at - top;
            if wheel > 6000. {
                let first = ui.get_items().row_data(0).unwrap().id;
                assert_eq!(read, first.as_str(), "at the top of the loaded part");
            }

            busy.set(false);
            for frame in 0..200 {
                frames(1);
                // Positions count from the top of the view: a notice above it moves both.
                let now = row_top(&ui, &read).map(|y| y - view.absolute_position().y);
                assert!(now.is_some_and(|now| (now - at).abs() < 1.), "wheel {wheel}, frame {frame}: {read} moved from {at} to {now:?}");
            }
            assert!(!ui.get_transcript_loading());
            assert_eq!(ui.get_items().row_count(), 300);
            assert!(loaded < 300);
        }
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_held_scroll_thumb_keeps_what_is_read_while_older_messages_arrive() {
        use crate::ui::{AppBridge, AppWindow};
        use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::{ComponentHandle, LogicalPosition, Model, VecModel};

        i_slint_backend_testing::init_no_event_loop();
        let frames = |count: usize| {
            for _ in 0..count {
                mock_elapsed_time(std::time::Duration::from_millis(8));
            }
        };
        // The thumb is pressed at the end of the chat, dragged a little up, and
        // dragged to the top.
        for drag in [0., 40., 10_000.] {
            let busy = Rc::new(Cell::new(false));
            let (server, mut window) = pair_with_busy_link(busy.clone());
            let long = several_parts(&server, &mut window, 300).to_string();
            let ui = AppWindow::new().unwrap();
            let _bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(window)), Rc::new(VecModel::default()));
            ui.set_right_visible(false);
            ui.window().set_size(slint::LogicalSize::new(900., 600.));
            ui.show().unwrap();
            let row = ui.get_threads().iter().position(|row| row.id.as_str() == long).unwrap();
            ui.invoke_select_thread(row as i32);
            while ui.get_items().row_count() <= TAIL_MESSAGES {
                frames(1);
            }
            busy.set(true);
            frames(100);
            let view = ElementHandle::find_by_element_id(&ui, "ChatPane::transcript").next().unwrap();
            let part = |id: &str| view.query_descendants().match_id(id).find_all().into_iter().next().unwrap();
            let track = part("VerticalScrollView::bar");
            let thumb = part("VerticalScrollbar::thumb");
            let button = PointerEventButton::Left;
            let grab = thumb.size().height / 2.;
            let start = thumb.absolute_position().y + grab;
            let mut position = LogicalPosition::new(thumb.absolute_position().x + 3., start);
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            let track_top = track.absolute_position().y;
            let lowest = track_top + grab;
            while position.y > (start - drag).max(lowest) {
                position.y = (position.y - 2.).max(lowest);
                ui.window().dispatch_event(WindowEvent::PointerMoved { position });
                frames(1);
            }
            frames(60);
            let top = view.absolute_position().y;
            let (read, _) = ui
                .get_items()
                .iter()
                .filter_map(|item| row_top(&ui, &item.id).map(|y| (item.id.to_string(), y)))
                .find(|(_, y)| *y >= top)
                .expect("a row starts in view");
            // The end of a chat stays at the bottom of the view, the rest at its
            // top, also when a notice above changes the height of the view.
            let base = || view.absolute_position().y + if drag == 0. { view.size().height } else { 0. };
            let place = || row_top(&ui, &read).map(|y| y - base());
            let at = place().unwrap();
            assert!(ui.get_items().row_count() < 300);

            busy.set(false);
            for frame in 0..200 {
                frames(1);
                let now = place();
                assert!(now.is_some_and(|now| (now - at).abs() < 1.), "drag {drag}, frame {frame}: {read} moved from {at} to {now:?}");
            }
            assert_eq!(ui.get_items().row_count(), 300);
            // The fixture's agent cannot start. Its notice takes room from the
            // track, which would move the pointer's place on it.
            ui.invoke_dismiss_connection_notice();
            frames(60);
            assert_eq!(track.absolute_position().y, track_top, "drag {drag}: the track moved");

            // The thumb still under the pointer goes on from here without a jump:
            // one pixel up, or down when it is already at the top.
            let step = if position.y > lowest { -1. } else { 1. };
            position.y += step;
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            frames(1);
            let now = place();
            assert!(
                now.is_some_and(|now| (now - at) * -step > 0. && (now - at).abs() < view.size().height),
                "drag {drag}: {step} px moved {read} from {at} to {now:?}"
            );
            // And still reaches the first message of the chat.
            position.y = lowest;
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            frames(20);
            assert!(row_top(&ui, "message-1").is_some(), "drag {drag}: the top of the chat");
            let shown = ui.get_items().iter().find_map(|item| row_top(&ui, &item.id).map(|y| (item.id.to_string(), y))).unwrap();
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            frames(100);
            let after = row_top(&ui, &shown.0);
            assert!(after.is_some_and(|after| (after - shown.1).abs() < 1.), "drag {drag}: release moved {shown:?} to {after:?}");
        }
    }

    /// The server only drops a chat that it saw closed, so a chat left and
    /// reopened between two syncs gets no transcript again.
    #[test]
    fn reopening_a_chat_before_the_next_sync_does_not_wait_for_its_history() {
        let busy = Rc::new(Cell::new(false));
        let (server, mut window) = pair_with_busy_link(busy.clone());
        let first = window.create_thread(AgentId::OpenCode, "/tmp/first");
        add_messages(&server, first, 10);
        let second = window.create_thread(AgentId::OpenCode, "/tmp/second");
        assert!(window.select(first));
        window.poll();
        assert!(!window.transcript_loading(first));

        busy.set(true);
        assert!(window.select(second));
        window.poll();
        assert!(window.select(first));
        busy.set(false);
        window.poll();
        assert!(!window.transcript_loading(first));
        assert_eq!(window.thread(first).unwrap().messages.len(), 10);
    }

    #[test]
    fn a_later_window_starts_with_everything() {
        let (server, mut window) = pair();
        let thread = window.create_thread(AgentId::OpenCode, "/tmp/chat");
        add_messages(&server, thread, 5);
        drop(window);
        let link = MemoryLink { server: server.clone(), mirror: MirrorCache::default(), open: Vec::new(), connected: false, busy: Rc::default() };
        let mut later = Controller::remote(Box::new(link), UiSettings::default(), VoiceSettings::default(), true, None);
        later.poll();
        later.poll();
        assert_eq!(later.thread(thread).unwrap().messages.len(), 5);
    }

    /// A new chat has no messages, but its session starts at once: the
    /// window must not show “Loading messages…” over it.
    #[test]
    fn an_empty_open_chat_is_loaded_and_not_waiting_for_messages() {
        let (server, mut window) = pair();
        let chat = window.create_thread(AgentId::OpenCode, "/tmp/chat");
        {
            let mut server = server.borrow_mut();
            // As the server does when the chat's session starts.
            let crate::domain::ChatState { threads, ids, .. } = &mut server.chat;
            let thread = threads.iter_mut().find(|thread| thread.id == chat).unwrap();
            if thread.active_segment.is_none() {
                thread.add_segment(ids, AgentId::OpenCode);
            }
            server.touch();
        }
        for _ in 0..3 {
            window.poll();
        }
        assert!(window.thread(chat).unwrap().active_segment.is_some());
        assert!(!window.transcript_loading(chat), "an empty chat has nothing to load");
        add_messages(&server, chat, 1);
        window.poll();
        assert_eq!(window.thread(chat).unwrap().messages.len(), 1);
        assert!(!window.transcript_loading(chat));
    }

    /// A timer of an inactive window sends commands too. What their replies
    /// bring must repaint the window, or it shows an old transcript, or
    /// “Loading messages…” over a whole one.
    #[test]
    fn what_a_command_reply_brings_reaches_the_next_poll() {
        let (server, mut window) = pair();
        let chat = window.create_thread(AgentId::OpenCode, "/tmp/chat");
        for _ in 0..3 {
            window.poll();
        }
        assert!(!window.poll(), "nothing changed");
        add_messages(&server, chat, 2);
        window.expect_outside_changes();
        assert_eq!(window.thread(chat).unwrap().messages.len(), 2, "the reply brought the messages");
        assert!(!window.transcript_loading(chat));
        assert!(window.poll(), "the window repaints for them");
        assert!(!window.poll());
    }
}
