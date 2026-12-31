//! The application controller: chat state, ACP segment workers and persistence.

mod controller;
pub(crate) mod workspace_context;
pub mod handoff;
mod opencode_sessions;

pub use controller::{
    AdapterUpdate, AdapterUpdateView, CheckState, UpdatePhase, UpdateState,
    ConfigChoice, ConfigControl, ConfigOption, ConfigSelection, ContextUsage, Controller,
    DiffSnapshot, DropSpot, ForkAnchor, ImportBatchOutcome, ImportRowMark, ImportSession, ImportState,
    LaunchProvider, LinkEvent, MirrorCache, MovePlan, RemoteLink, CommandReply, PermissionId, PermissionView, ReconnectOutcome, SendRejection,
    SessionConfigState, WorkspaceProblem, WorkspaceTarget, login_hint,
};
pub(crate) use controller::{ChildPlace, ChildSendOptions, Process, READ_ACTIONS, StartedProcess, processes, wait_text, ImportCallerKey, ImportConnection, ImportListingError, ImportOwner, SettingsScope, ServerSettings, Setup};
