//! Roles and notes of a project for the chat that leads its
//! subagents, and for the user.

use super::aliases::caller_project;
use super::*;
use crate::project_storage::{Origin, Role};

/// One call with its project resolved before authorization.
#[derive(Clone)]
pub(super) struct ProjectCall {
    project: PathBuf,
    /// Names what is changed, so an approval never covers a later change.
    pub(super) target: String,
    pub(super) reason: String,
}

impl ProjectCall {
    pub(super) fn project(&self) -> &Path {
        &self.project
    }
}

fn role(params: &Params) -> Result<Role, ApiError> {
    let text = |key| Ok::<_, ApiError>(params.optional_str(key)?.map(|text| text.trim().to_owned()));
    Ok(Role {
        name: params.required_str("name")?.to_owned(),
        connector: params.required_str("connector")?.trim().to_owned(),
        model: text("model")?,
        effort: text("effort")?,
        rules: text("rules")?.unwrap_or_default(),
        origin: Origin::Profile,
    })
}

pub(super) fn prepare(
    caller: &Caller,
    spec: &OperationSpec,
    params: &Params,
    controller: &Controller,
) -> Result<ProjectCall, ApiError> {
    // An approval cannot make an agent the user, so none is requested.
    if spec.owner_only && !caller.is_owner() {
        return Err(owner_action_required(spec.id));
    }
    let (project, chat) = caller_project(caller, params, controller)?;
    let reads = spec.id == "storage.list";
    let child = chat
        .and_then(|id| controller.thread(id))
        .is_some_and(|chat| chat.subagent.is_some());
    if child && !reads {
        return Err(ApiError::invalid_state(
            "A subagent cannot change what the project shares. Tell the chat that created you.",
        ));
    }
    let text = |key| params.required_str(key).map(ToOwned::to_owned);
    let (parts, reason) = match spec.id {
        "storage.set_role" => {
            let role = role(params)?;
            let rules = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&role.rules));
            let mut shown = role.rules.chars().take(200).collect::<String>();
            if shown.len() < role.rules.len() {
                shown.push_str(" … (cut here)");
            }
            (
                vec!["role".into(), role.name.clone(), role.setup(), rules[..16].to_owned()],
                format!("Set the project role “{}” ({}): {shown}", role.name, role.setup()),
            )
        }
        "storage.remove_role" => {
            let name = text("name")?;
            (vec!["role".into(), name.clone()], format!("Remove the project role “{name}”."))
        }
        "storage.add_note" => {
            let note = text("text")?;
            (vec!["note".into(), note.clone()], format!("Tell every new subagent: {note}"))
        }
        "storage.remove_note" => {
            let note = text("text")?;
            (vec!["note".into(), note.clone()], format!("Remove the project note “{note}”."))
        }
        _ => (Vec::new(), "List what the project shares with its subagents.".into()),
    };
    let target = format!("project:{}", json!(parts));
    if target.len() > 512 {
        return Err(ApiError::invalid_params("the text is too long"));
    }
    Ok(ProjectCall { project, target, reason })
}

fn contents_json(controller: &Controller, project: &Path) -> Value {
    let contents = controller.project_contents(project);
    let files = contents
        .files
        .iter()
        .map(|file| {
            json!({
                "file": file.file,
                "review": file.review,
                "problem": file.problem,
                "hash": file.hash
            })
        })
        .collect::<Vec<_>>();
    json!({
        "roles": contents.roles,
        "notes": contents.notes,
        "docs": contents.docs,
        "folder": { "allowed": contents.allowed, "files": files }
    })
}

pub(super) fn dispatch(
    spec: &OperationSpec,
    call: &ProjectCall,
    params: &Params,
    controller: &mut Controller,
) -> Result<Value, ApiError> {
    let project = &*call.project;
    match spec.id {
        "storage.list" => {}
        "storage.set_role" => controller
            .project_storage()
            .set_role(project, &role(params)?)
            .map_err(ApiError::invalid_params)?,
        "storage.remove_role" => controller
            .project_storage()
            .remove_role(project, params.required_str("name")?)
            .map_err(ApiError::invalid_params)?,
        "storage.add_note" => controller
            .project_storage()
            .add_note(project, params.required_str("text")?)
            .map_err(ApiError::invalid_params)?,
        "storage.remove_note" => {
            let removed = controller
                .project_storage()
                .remove_note(project, params.required_str("text")?)
                .map_err(ApiError::invalid_params)?;
            let mut value = contents_json(controller, project);
            value["removed"] = json!(removed);
            return Ok(value);
        }
        "storage.allow" => controller
            .project_storage()
            .allow(project, params.optional_bool("allowed")?.unwrap_or(true))
            .map_err(ApiError::store)?,
        "storage.approve" => controller
            .project_storage()
            .approve(project, params.required_str("file")?, params.required_str("hash")?)
            .map_err(ApiError::invalid_params)?,
        _ => return Err(ApiError::method_not_found()),
    }
    Ok(contents_json(controller, project))
}
