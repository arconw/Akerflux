//! Register project main subscriptions and receipts from the caller's Git push.

use super::aliases::caller_project;
use super::storage::ProjectCall;
use super::*;
use crate::main_push::Receipt;

pub(super) fn project_call(
    caller: &Caller,
    operation: &str,
    params: &Params,
    controller: &Controller,
) -> Result<ProjectCall, ApiError> {
    if matches!(operation, "main.subscribe" | "main.unsubscribe") {
        if !matches!(caller, Caller::Parent { .. }) {
            return Err(ApiError::invalid_state("Main subscriptions require a caller bound to a chat."));
        }
        let (project, _) = caller_project(caller, params, controller)?;
        let reason = if operation == "main.subscribe" {
            "Wake this chat when someone else pushes to its project’s main branch."
        } else {
            "Stop main push updates for this chat."
        };
        return Ok(ProjectCall::new(project, format!("project:{}", json!([operation])), reason.into()));
    }

    let workspace = canonical_workspace_param(params.required_str("workspace")?)?;
    let (root, repository) = crate::aliases::repository(&workspace)
        .ok_or_else(|| ApiError::invalid_state("The workspace is outside a Git working tree."))?;
    let project = match caller {
        Caller::Parent { thread, .. } => {
            let project = controller.project_of(*thread).ok_or_else(|| ApiError::not_found("Chat unavailable"))?;
            if crate::aliases::repository(&project).is_none_or(|(_, own)| own != repository) {
                return Err(ApiError::invalid_params("A chat can record pushes only in its project."));
            }
            project
        }
        Caller::Local | Caller::Owner { .. } => root,
        Caller::Agent { .. } => return Err(ApiError::invalid_state("A push receipt requires a user or a chat-bound caller.")),
    };
    Ok(ProjectCall::new(project, "project:[\"main\",\"push\"]".into(), "Register a push to origin/main.".into()))
}

pub(super) fn dispatch(
    caller: &Caller,
    operation: &str,
    params: &Params,
    controller: &mut Controller,
) -> Result<Value, ApiError> {
    if operation == "main.push_receipt" {
        let before = params.optional_str("before")?.map(ToOwned::to_owned);
        let Some(after) = params.optional_str("after")? else {
            if before.is_some() {
                return Err(ApiError::invalid_params("A push receipt must include its new commit."));
            }
            return Ok(json!({ "recorded": false }));
        };
        let workspace = canonical_workspace_param(params.required_str("workspace")?)?;
        let author = match caller {
            Caller::Parent { thread, .. } => Some(*thread),
            _ => None,
        };
        controller.record_main_push(&workspace, &Receipt { before, after: after.into() }, author)
            .map_err(ApiError::invalid_state)?;
        return Ok(json!({ "recorded": true }));
    }
    let Caller::Parent { thread, .. } = caller else {
        return Err(ApiError::invalid_state("Main subscriptions require a caller bound to a chat."));
    };
    let subscribe = operation == "main.subscribe";
    controller.set_main_subscription(*thread, subscribe).map_err(ApiError::invalid_state)?;
    Ok(json!({ "subscribed": subscribe }))
}
