//! The owner's window as a client of the server: `desktop.hello`,
//! `desktop.sync` and `desktop.command`. Only the owner may call them.

use super::*;
use crate::desktop_sync::{Call, ChatPermissionsView, Command, Hello, SyncReply, SyncRequest};

/// Buffers of a window connection: a sync reply carries transcript chunks and
/// a send carries pictures.
pub(super) const MAX_WINDOW_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct DesktopPeer {
    mirror: crate::app::MirrorCache,
    open: Vec<ThreadId>,
    approvals_count: Option<usize>,
    approvals: Value,
    /// The chat whose diff contents this window shows, once it said.
    shown_diff: Option<Option<ThreadId>>,
}

impl ApiServer {
    pub(super) fn desktop_call(
        &mut self,
        index: usize,
        caller: &Caller,
        method: &str,
        params: Value,
        controller: &mut Controller,
    ) -> Result<Value, ApiError> {
        if !caller.is_owner() {
            return Err(owner_action_required(method));
        }
        match method {
            "desktop.hello" => Ok(json!(Hello {
                build: crate::build_info::BuildInfo::current(),
                protocol: crate::desktop_sync::PROTOCOL,
                oldest_window: crate::desktop_sync::OLDEST_WINDOW,
                ui: Some(controller.ui_settings().clone()),
                profile: self.profile.dir().to_path_buf(),
                work_in_progress: controller.work_in_progress(),
                executable: crate::build_info::program().ok(),
            })),
            "desktop.sync" => {
                let request: SyncRequest = serde_json::from_value(params)
                    .map_err(|error| ApiError::invalid_params(error.to_string()))?;
                let reply = self.desktop_sync(index, Some(request.open), controller);
                serde_json::to_value(reply).map_err(|error| ApiError::internal(error.to_string()))
            }
            "desktop.command" => {
                let command: Command = serde_json::from_value(
                    params.get("command").cloned().unwrap_or(Value::Null),
                )
                .map_err(|error| ApiError::invalid_params(error.to_string()))?;
                let outcome = match command {
                    Command::ShowDiff { thread } => {
                        if let Some(peer) = self.peers.get_mut(index) {
                            peer.desktop.get_or_insert_default().shown_diff = Some(thread);
                        }
                        Ok(Value::Bool(self.watch_diffs(controller)))
                    }
                    Command::ApprovalDecide { id, scope, approve } => self
                        .desktop_approval_decide(&id, &scope, approve, controller)
                        .map(|()| Value::Null)
                        .map_err(|error| error.message),
                    Command::ApprovalRevoke { id } => self
                        .desktop_approval_revoke(&id, controller)
                        .map(|()| Value::Null)
                        .map_err(|error| error.message),
                    command => controller.execute_remote(command),
                };
                // The changes go back with the result, so the window reads its
                // own writes before it renders again.
                let sync = self.desktop_sync(index, None, controller);
                let result = match outcome {
                    Ok(value) => json!({ "ok": value }),
                    Err(message) => json!({ "error": message }),
                };
                Ok(json!({
                    "result": result,
                    "sync": serde_json::to_value(sync)
                        .map_err(|error| ApiError::internal(error.to_string()))?,
                }))
            }
            "desktop.call" => {
                let call: Call = serde_json::from_value(params.get("call").cloned().unwrap_or(Value::Null))
                    .map_err(|error| ApiError::invalid_params(error.to_string()))?;
                self.desktop_answer(call, controller).map_err(ApiError::invalid_state)
            }
            _ => Err(ApiError::method_not_found()),
        }
    }

    /// Keeps the diff contents that any open window shows, and releases the
    /// rest once the last window that showed them closes or looks away.
    pub(super) fn watch_diffs(&mut self, controller: &mut Controller) -> bool {
        let mut asked = false;
        let mut shown = Vec::new();
        for peer in self.peers.iter().filter(|peer| !peer.closed) {
            if let Some(choice) = peer.desktop.as_ref().and_then(|desktop| desktop.shown_diff) {
                asked = true;
                if let Some(id) = choice
                    && !shown.contains(&id)
                {
                    shown.push(id);
                }
            }
        }
        if (!asked && self.diff_watch.is_none()) || self.diff_watch.as_ref() == Some(&shown) {
            return false;
        }
        self.diff_watch = Some(shown.clone());
        controller.show_diffs(&shown)
    }

    /// Answers a slow [`Call`] from a worker, so that the server goes on
    /// while an agent starts.
    pub(super) fn start_slow_call(&mut self, index: usize, id: Value, params: Value, controller: &Controller) {
        let (peer, tx, error_id) = (self.peers[index].id, self.check_tx.clone(), id.clone());
        let (limits, launch) = (controller.usage_limits(), controller.agent_launch_provider());
        let catalog = controller.model_catalog();
        let answer = move || -> Result<Value, String> {
            let call: Call = serde_json::from_value(params.get("call").cloned().unwrap_or(Value::Null))
                .map_err(|error| error.to_string())?;
            let value = match call {
                Call::UsageLimits { agent, workspace, again } => {
                    let reading = match launch(agent) {
                        Ok(launch) if again => limits.read_again(agent, launch, &workspace),
                        Ok(launch) => limits.read(agent, launch, &workspace),
                        Err(error) => crate::limits::Reading::Failed { message: error.to_string() },
                    };
                    serde_json::to_value(reading)
                }
                Call::SuggestCommit { agent, workspace } => {
                    let message = (|| {
                        let context = crate::git_panel::Repository::open(&workspace)?.suggestion_context()?;
                        let launch = launch(agent).map_err(|error| error.to_string())?;
                        crate::git_panel::suggest_commit(launch, &context)
                    })();
                    serde_json::to_value(message)
                }
                Call::ConnectorCheck { command, args, env, sign_in, agent } => {
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let signing_in = sign_in;
                    let sign_in = sign_in.then_some((&cancel, crate::agents::SIGN_IN_TIMEOUT));
                    let checked = crate::agents::check_or_sign_in(&command, &args, &env, sign_in);
                    if signing_in && checked.is_ok() {
                        match agent {
                            Some(agent) => catalog.invalidate(agent),
                            // An older window does not name the connector.
                            None => catalog.invalidate_failed(),
                        }
                    }
                    serde_json::to_value(checked)
                }
                Call::ConnectorCandidates { adapter, extra, managed } => serde_json::to_value(
                    crate::desktop_sync::connector_candidates(&adapter, &extra, managed.as_deref()),
                ),
                _ => return Err("this call is not slow".into()),
            };
            value.map_err(|error| error.to_string())
        };
        let spawned = std::thread::Builder::new().name("akerflux-window-call".into()).spawn(move || {
            let result = answer().unwrap_or_else(|error| json!({ "Err": error }));
            let _ = tx.send(super::CompletedCheck { peer, id, result, event: false });
        });
        if let Err(error) = spawned
            && let Some(slot) = self.peers.get_mut(index)
        {
            slot.queue_error(error_id, &ApiError::internal(format!("could not start a worker: {error}")));
        }
    }

    /// Answers a window's [`Call`]. Those that need approvals or the profile
    /// are answered here, the rest by the controller.
    fn desktop_answer(&mut self, call: Call, controller: &mut Controller) -> Result<Value, String> {
        fn json<T: serde::Serialize>(value: T) -> Result<Value, String> {
            serde_json::to_value(value).map_err(|error| error.to_string())
        }
        let presets = || self.profile.configuration_dir().join(crate::store::PERMISSION_PRESETS_FILE);
        match call {
            Call::ChatPermissions { thread } => json(self.chat_permissions_view(controller, thread)),
            Call::SetChatRule { thread, operation, rule } => {
                json(self.set_chat_rule(controller, thread, &operation, rule)?)
            }
            Call::ApplyChatRules { thread, rules } => json(self.apply_chat_rules(controller, thread, &rules)?),
            Call::PermissionPresets => json(crate::store::PermissionPresets::load(&presets())?),
            Call::SavePermissionPresets { presets: library } => json(library.save(&presets())?),
            Call::Upload { name, bytes } => json(crate::server_files::store_upload(
                &self.profile.configuration_dir(),
                &name,
                &bytes,
            )?),
            Call::ServerStartup => json(crate::server_startup::status(self.profile.dir())),
            Call::ChooseServerStartup { system } => json(crate::server_startup::choose(self.profile.dir(), system)?),
            Call::UploadMore { path, bytes } => json(crate::server_files::append_upload(
                &self.profile.configuration_dir(),
                &path,
                &bytes,
            )?),
            call => controller.execute_call(call),
        }
    }

    /// What the Chat Permissions dialog shows about `thread`.
    pub(crate) fn chat_permissions_view(&self, controller: &Controller, thread: ThreadId) -> ChatPermissionsView {
        let mut effective: std::collections::BTreeMap<_, _> = crate::api::catalog::grantable_operations()
            .iter()
            .map(|operation| {
                let rule = self.chat_rule(controller, thread, operation.id);
                let standing = self.chat_action_standing(controller, thread, operation.id);
                (operation.id.to_owned(), (rule, standing))
            })
            .collect();
        let allow_models = controller.allows_model_edits(thread);
        effective.insert(
            crate::api::approvals::MODEL_EDIT_PERMISSION.to_owned(),
            (if allow_models { crate::store::PermissionRule::Allow } else { crate::store::PermissionRule::Ask }, allow_models),
        );
        let grants = controller.thread(thread).map_or_else(Vec::new, |chat| {
            let requester = chat.agent.as_str();
            let requests = self.approvals.requests_for_identity(Some(thread), &requester);
            let requests = requests.iter().map(|request| request.id.as_str()).collect::<std::collections::HashSet<_>>();
            self.approvals
                .grants()
                .into_iter()
                .filter(|grant| {
                    grant.status == crate::api::approvals::ApprovalGrantStatus::Active
                        && grant.requester == requester
                        && requests.contains(grant.request_id.as_str())
                })
                .collect()
        });
        ChatPermissionsView { rules: self.chat_rules(controller, thread), effective, grants }
    }

    fn desktop_sync(
        &mut self,
        index: usize,
        open: Option<Vec<ThreadId>>,
        controller: &mut Controller,
    ) -> SyncReply {
        let mut peer = self
            .peers
            .get_mut(index)
            .and_then(|peer| peer.desktop.take())
            .unwrap_or_default();
        if let Some(open) = open {
            peer.open = open;
        }
        let count = self.approvals.event_count();
        if peer.approvals_count != Some(count) {
            peer.approvals_count = Some(count);
            peer.approvals = self.desktop_approvals(controller);
        }
        let mut reply = peer
            .mirror
            .sync(controller, &peer.open, &peer.approvals);
        reply.exiting = self.exit_at.is_some();
        if let Some(slot) = self.peers.get_mut(index) {
            slot.desktop = Some(peer);
        }
        reply
    }

    /// Pending requests, grants and audit for the window's approval views.
    fn desktop_approvals(&mut self, controller: &mut Controller) -> Value {
        let pending = self.desktop_permissions_pending(controller).unwrap_or_default();
        let grants = self.desktop_approval_grants(controller).unwrap_or_default();
        let audit = self.desktop_approval_audit(controller).unwrap_or_default();
        let threads = self
            .approvals
            .requests()
            .into_iter()
            .filter_map(|request| request.owning_thread.map(|thread| (request.id, thread)))
            .collect::<Vec<_>>();
        json!({
            "event_count": self.approvals.event_count(),
            "pending": pending,
            "grants": grants,
            "audit": audit,
            "request_threads": threads,
        })
    }
}
