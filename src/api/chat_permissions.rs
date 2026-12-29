use super::{
    ApiServer,
    approvals::{ApprovalGrantStatus, MODEL_EDIT_PERMISSION},
    catalog,
};
use crate::{
    app::Controller, desktop_sync::ChatPermissionsView, domain::ThreadId, store::PermissionRule,
};
use std::collections::{BTreeMap, HashSet};

impl ApiServer {
    /// What the Chat Permissions dialog shows about `thread`.
    pub(crate) fn chat_permissions_view(
        &self,
        controller: &Controller,
        thread: ThreadId,
    ) -> ChatPermissionsView {
        let mut effective: BTreeMap<_, _> = catalog::grantable_operations()
            .iter()
            .map(|operation| {
                let rule = self.chat_rule(controller, thread, operation.id);
                let standing = self.chat_action_standing(controller, thread, operation.id);
                (operation.id.to_owned(), (rule, standing))
            })
            .collect();
        let allow_models = controller.allows_model_edits(thread);
        let model_rule = if allow_models {
            PermissionRule::Allow
        } else {
            PermissionRule::Ask
        };
        effective.insert(MODEL_EDIT_PERMISSION.to_owned(), (model_rule, allow_models));

        let grants = controller.thread(thread).map_or_else(Vec::new, |chat| {
            let requester = chat.agent.as_str();
            let approvals = self.approvals();
            let requests = approvals.requests_for_identity(Some(thread), &requester);
            let requests: HashSet<_> = requests.iter().map(|request| request.id.as_str()).collect();
            approvals
                .grants()
                .into_iter()
                .filter(|grant| {
                    grant.status == ApprovalGrantStatus::Active
                        && grant.requester == requester
                        && requests.contains(grant.request_id.as_str())
                })
                .collect()
        });
        ChatPermissionsView {
            rules: self.chat_rules(controller, thread),
            effective,
            grants,
        }
    }
}
