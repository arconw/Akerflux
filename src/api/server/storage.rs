//! Roles, notes and worktrees of a project for the chat that leads its
//! subagents, and for the user.

use super::aliases::caller_project;
use super::*;
use crate::app::Setup;
use crate::project_storage::{Group, ModelSetup, Origin, Role, setups_line};

/// One call with its project resolved before authorization.
#[derive(Clone)]
pub(super) struct ProjectCall {
    project: PathBuf,
    /// Names what is changed, so an approval never covers a later change.
    pub(super) target: String,
    pub(super) reason: String,
    /// Changes what the user set by hand, so it needs the user's permission.
    pub(super) set_by_user: bool,
    pub(super) changes_models: bool,
    setup: Option<Setup>,
}

impl ProjectCall {
    pub(super) fn new(project: PathBuf, target: String, reason: String) -> Self {
        Self { project, target, reason, set_by_user: false, changes_models: false, setup: None }
    }

    pub(super) fn project(&self) -> &Path {
        &self.project
    }
}

/// The models in priority order: `setups`, or one from `connector`, `model`
/// and `effort`.
fn setups(params: &Params) -> Result<Option<Vec<ModelSetup>>, ApiError> {
    let text = |key| Ok::<_, ApiError>(params.optional_str(key)?.map(|text| text.trim().to_owned()));
    if let Some(connector) = text("connector")? {
        if params.get("setups").is_some() {
            return Err(ApiError::invalid_params("pass either connector, model and effort, or setups"));
        }
        return Ok(Some(vec![ModelSetup { connector, model: text("model")?, effort: text("effort")? }]));
    }
    if params.get("model").is_some() || params.get("effort").is_some() {
        return Err(ApiError::invalid_params("model and effort require a connector"));
    }
    let Some(listed) = params.get("setups") else { return Ok(None) };
    let mut setups = serde_json::from_value::<Vec<ModelSetup>>(listed.clone())
        .map_err(|error| ApiError::invalid_params(format!("setups: {error}")))?;
    for setup in &mut setups {
        setup.connector = setup.connector.trim().to_owned();
        let trimmed = |value: &mut Option<String>| {
            *value = value.as_deref().map(str::trim).filter(|value| !value.is_empty()).map(ToOwned::to_owned);
        };
        trimmed(&mut setup.model);
        trimmed(&mut setup.effort);
    }
    Ok(Some(setups))
}

fn role(params: &Params, previous: Option<&Role>) -> Result<Role, ApiError> {
    Ok(Role {
        name: params.required_str("name")?.to_owned(),
        setups: setups(params)?.unwrap_or_else(|| previous.map(|role| role.setups.clone()).unwrap_or_default()),
        rules: params.optional_str("rules")?
            .map(|rules| rules.trim().to_owned())
            .or_else(|| previous.map(|role| role.rules.clone())).unwrap_or_default(),
        origin: Origin::Profile,
    })
}

fn group(params: &Params, previous: Option<&Group>) -> Result<Group, ApiError> {
    let roles = params.get("roles").cloned().unwrap_or_default();
    Ok(Group {
        name: params.required_str("name")?.to_owned(),
        roles: serde_json::from_value(roles)
            .map_err(|error| ApiError::invalid_params(format!("roles: {error}")))?,
        setups: setups(params)?.unwrap_or_else(|| previous.map(|group| group.setups.clone()).unwrap_or_default()),
        text: params.optional_str("text")?
            .map(|text| text.trim().to_owned())
            .or_else(|| previous.map(|group| group.text.clone())).unwrap_or_default(),
        origin: Origin::Profile,
    })
}

/// A role with its first model also as `connector`, `model` and `effort`,
/// as clients before model lists read it.
fn role_json(role: &Role) -> Value {
    let mut value = json!(role);
    if let Some(first) = role.setups.first() {
        value["connector"] = json!(first.connector);
        value["model"] = json!(first.model);
        value["effort"] = json!(first.effort);
    }
    value
}

/// How a longer text begins, and a hash of all of it for the approval.
fn shown(text: &str) -> (String, String) {
    let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(text));
    let mut shown = text.chars().take(200).collect::<String>();
    if shown.len() < text.len() {
        shown.push_str(" … (cut here)");
    }
    (shown, hash[..16].to_owned())
}

fn model_list(setup: Option<&Setup>) -> &[ModelSetup] {
    match setup {
        Some(Setup::Role(role)) => &role.setups,
        Some(Setup::Group(group)) => &group.setups,
        None => &[],
    }
}

pub(super) fn prepare(
    caller: &Caller,
    spec: &OperationSpec,
    params: &Params,
    controller: &mut Controller,
) -> Result<ProjectCall, ApiError> {
    // An approval cannot make an agent the user, so none is requested.
    if spec.owner_only && !caller.is_owner() {
        return Err(owner_action_required(spec.id));
    }
    let (project, chat) = caller_project(caller, params, controller)?;
    let reads = matches!(spec.id, "storage.list" | "worktrees.list");
    let is_setup = spec.id.ends_with("_role") || spec.id.ends_with("_group");
    let child = chat
        .and_then(|id| controller.thread(id))
        .is_some_and(|chat| chat.subagent.is_some());
    if child && !reads && !is_setup {
        return Err(ApiError::invalid_state(
            "A subagent cannot change what the project shares. Tell the chat that created you.",
        ));
    }
    let text = |key| params.required_str(key).map(ToOwned::to_owned);
    let previous = match spec.id {
        "storage.set_role" | "storage.remove_role" => controller.project_storage()
            .profile_role(&project, params.required_str("name")?)
            .map(|role| role.map(Setup::Role)),
        "storage.set_group" | "storage.remove_group" => controller.project_storage()
            .profile_group(&project, params.required_str("name")?)
            .map(|group| group.map(Setup::Group)),
        _ => Ok(None),
    }.map_err(ApiError::invalid_params)?;
    let old_models = model_list(previous.as_ref());
    let mut setup = None;
    let (mut parts, mut reason) = match spec.id {
        "storage.set_role" => {
            let old = match &previous { Some(Setup::Role(role)) => Some(role), _ => None };
            let role = role(params, old)?;
            let (shown, hash) = shown(&role.rules);
            let detail = role.setup();
            let parts = vec!["role".into(), role.name.clone(), detail.clone(), hash];
            let reason = format!("Set the project role “{}” ({detail}): {shown}", role.name);
            setup = Some(Setup::Role(role));
            (parts, reason)
        }
        "storage.set_group" => {
            let old = match &previous { Some(Setup::Group(group)) => Some(group), _ => None };
            let group = group(params, old)?;
            let ((shown, hash), roles) = (shown(&group.text), group.roles.join(", "));
            let models = setups_line(&group.setups);
            let what = if models.is_empty() { roles } else { format!("{roles}; {models}") };
            let parts = vec!["group".into(), group.name.clone(), what.clone(), hash];
            let reason = format!("Set the group “{}” ({what}): {shown}", group.name);
            setup = Some(Setup::Group(group));
            (parts, reason)
        }
        "storage.remove_group" => {
            let name = text("name")?;
            check_remove_setup(controller, &project, "group", &name)?;
            (vec!["group".into(), name.clone()], format!("Remove the group “{name}”."))
        }
        "storage.remove_role" => {
            let name = text("name")?;
            check_remove_setup(controller, &project, "role", &name)?;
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
        "worktrees.remove" => {
            if params.optional_str("accept")?.is_some() && !caller.is_owner() {
                return Err(owner_action_required(spec.id));
            }
            let name = text("name")?;
            (vec!["worktree".into(), name.clone()], format!("Remove the worktree “{name}”."))
        }
        "worktrees.protect" => {
            let on = switched_on(params)?;
            let protected = controller.project_contents(&project).main_checkout_read_only();
            if protected && !on && !caller.is_owner() {
                return Err(owner_action_required(spec.id));
            }
            let state = if on { "read-only" } else { "writable" };
            (
                vec!["main checkout".into(), state.into()],
                format!("Make the main checkout {state} for agents in worktrees."),
            )
        }
        "worktrees.clean" => {
            let days = clean_days(params)?;
            let remove = params.optional_bool("remove")? == Some(true);
            let verb = if remove { "Delete" } else { "List" };
            (
                vec!["builds".into(), verb.to_lowercase(), days.to_string()],
                format!("{verb} build folders in worktrees that are unused for {days} days."),
            )
        }
        _ => (Vec::new(), "List what the project shares with its subagents.".into()),
    };
    let new_models = model_list(setup.as_ref());
    let changes_models = is_setup && old_models != new_models;
    if changes_models {
        let binding = json!([previous, setup]).to_string();
        let hash = <sha2::Sha256 as sha2::Digest>::digest(binding);
        let description = if new_models.is_empty() {
            format!("Clear models ({})", setups_line(old_models))
        } else {
            format!("Models: {}", setups_line(new_models))
        };
        parts.truncate(2);
        parts.push(description.chars().take(70).collect());
        parts.push(format!("models:{hash:x}"));
        reason = format!("{description}. {reason}");
    }
    let target = format!("project:{}", json!(parts));
    if target.len() > 512 {
        return Err(ApiError::invalid_params("the text is too long"));
    }
    let mut call = ProjectCall::new(project, target, reason);
    let only_models_changed = changes_models && match (&previous, &setup) {
        (Some(Setup::Role(old)), Some(Setup::Role(new))) => old.rules == new.rules,
        (Some(Setup::Group(old)), Some(Setup::Group(new))) => old.text == new.text && old.roles == new.roles,
        _ => false,
    };
    call.changes_models = changes_models;
    call.setup = setup;
    call.set_by_user = is_setup && chat.is_some() && {
        let trusted = chat.is_some_and(|id| controller.allows_model_edits(id));
        let name = params.required_str("name")?;
        !(only_models_changed && trusted) && controller.project_contents(&call.project).by_user.contains(name)
    };
    Ok(call)
}

/// Removes a role or group that nothing needs. The settings of the project
/// have a question instead.
fn check_remove_setup(
    controller: &Controller,
    project: &Path,
    kind: &str,
    name: &str,
) -> Result<(), ApiError> {
    let contents = controller.project_contents(project);
    let origin = match kind {
        "role" => contents.role(name).map(|role| role.origin),
        _ => contents.group(name).map(|group| group.origin),
    };
    let origin = origin.ok_or_else(|| {
        ApiError::invalid_params(format!("There is no {kind} `{name}`."))
    })?;
    // One with this name in the project folder stays in use.
    if origin == Origin::Profile
        && let Some(uses) = controller.setup_uses(project, name).map_err(ApiError::store)?
    {
        return Err(ApiError::invalid_state(format!("`{name}` is in {uses}. Change that first.")));
    }
    Ok(())
}

fn switched_on(params: &Params) -> Result<bool, ApiError> {
    params.optional_bool("on")?.ok_or_else(|| ApiError::invalid_params("on is required"))
}

fn clean_days(params: &Params) -> Result<u64, ApiError> {
    match params.optional_u64("days")?.unwrap_or(crate::worktrees::CLEAN_AFTER_DAYS) {
        0 => Err(ApiError::invalid_params("days must be at least 1")),
        days => Ok(days),
    }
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
        "roles": contents.roles.iter().map(role_json).collect::<Vec<_>>(),
        "groups": contents.groups,
        "by_user": contents.by_user,
        "notes": contents.notes,
        "docs": contents.docs,
        "folder": { "allowed": contents.allowed, "files": files }
    })
}

fn worktrees_json(controller: &Controller, project: &Path) -> Result<Value, ApiError> {
    let store = controller.worktrees().map_err(ApiError::store)?;
    let rows = controller
        .project_worktrees(project)
        .into_iter()
        .map(|(row, chat)| {
            Ok(json!({
                "name": row.name,
                "branch": row.name,
                "path": store.path(project, &row.name).map_err(ApiError::store)?,
                "chat": row.chat,
                "title": chat.map(|chat| chat.title.as_str()),
                "used_at": chat.and_then(|chat| chat.updated_at),
                "status": row.status(),
                "busy": row.is_busy(),
                "problem": row.problem(),
                "risk": row.risk()
            }))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(json!({
        "worktrees": rows,
        "checking": controller.checking_worktrees(),
        "cleaning": store.cleaning(project),
        "main_checkout": if controller.project_contents(project).main_checkout_read_only() {
            "read-only"
        } else {
            "writable"
        }
    }))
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
        "storage.set_role" | "storage.set_group" => match &call.setup {
            Some(Setup::Role(role)) => controller.project_storage().set_role(project, role),
            Some(Setup::Group(group)) => controller.project_storage().set_group(project, group),
            None => return Err(ApiError::internal("The role or group was not prepared.")),
        }.map_err(ApiError::invalid_params)?,
        "storage.remove_role" | "storage.remove_group" => controller
            .remove_setup(project, params.required_str("name")?)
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
        "worktrees.list" => {
            if params.optional_bool("check")? == Some(true) {
                controller.check_worktrees();
            }
            return worktrees_json(controller, project);
        }
        "worktrees.remove" => {
            let accepted = params.optional_str("accept")?.map(ToOwned::to_owned);
            controller
                .remove_worktree(project, params.required_str("name")?, accepted)
                .map_err(ApiError::invalid_state)?;
            return worktrees_json(controller, project);
        }
        "worktrees.protect" => {
            let writable = !switched_on(params)?;
            controller
                .project_storage()
                .set_main_writable(project, writable)
                .map_err(ApiError::store)?;
            return worktrees_json(controller, project);
        }
        "worktrees.clean" => {
            let remove = params.optional_bool("remove")? == Some(true);
            let store = controller.worktrees().map_err(ApiError::store)?;
            store.clean(project, clean_days(params)?, remove);
            return worktrees_json(controller, project);
        }
        _ => return Err(ApiError::method_not_found()),
    }
    Ok(contents_json(controller, project))
}
