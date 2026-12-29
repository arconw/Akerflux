//! Shared aliases of a project: who may set them, and the reminder that names
//! the tools of a chat.

use super::*;
use crate::aliases::{Alias, AliasValue, Audience, belongs_to_project, normalize_name};

#[derive(Clone)]
enum SuggestedSave {
    Create,
    Reuse(Alias),
    Confirm(Alias),
    Replace(Alias),
}

/// One alias call with its project and values resolved before authorization.
#[derive(Clone)]
pub(super) struct AliasCall {
    pub(super) project: PathBuf,
    /// The value and audience are part of the approval target, so an approval
    /// never covers a later change of the same name.
    pub(super) target: String,
    pub(super) reason: String,
    pub(super) outside: bool,
    owner: Option<ThreadId>,
    alias: Option<Alias>,
    save: Option<SuggestedSave>,
}

/// The project a call is about, and the calling chat. A chat always means its
/// own project, other callers name one.
pub(super) fn caller_project(
    caller: &Caller,
    params: &Params,
    controller: &Controller,
) -> Result<(PathBuf, Option<ThreadId>), ApiError> {
    let requested = params.optional_str("workspace")?.map(canonical_workspace_param).transpose()?;
    match caller {
        Caller::Parent { thread, .. } => {
            let place = controller
                .chat_place_of(*thread)
                .ok_or_else(|| ApiError::not_found("Chat unavailable"))?;
            if requested.is_some_and(|requested| requested != place.project) {
                return Err(ApiError::invalid_params("A chat can use its own project only."));
            }
            Ok((place.project, Some(*thread)))
        }
        Caller::Owner { .. } | Caller::Local => {
            let project =
                requested.ok_or_else(|| ApiError::invalid_params("workspace is required"))?;
            Ok((project, None))
        }
        Caller::Agent { .. } => Err(ApiError::invalid_state(
            "This belongs to the project of a chat, and this credential has no chat.",
        )),
    }
}

pub(super) fn prepare(
    caller: &Caller,
    spec: &OperationSpec,
    params: &Params,
    controller: &Controller,
) -> Result<AliasCall, ApiError> {
    let (project, owner) = caller_project(caller, params, controller)?;
    let mut call = AliasCall {
        project,
        target: "aliases".into(),
        reason: "List the shared aliases of the project.".into(),
        outside: false,
        owner,
        alias: None,
        save: None,
    };
    match spec.id {
        "aliases.set" if params.optional_bool("suggested")? == Some(true) => {
            prepare_suggested_save(call, params, controller)
        }
        "aliases.set" if params.optional_str("confirm")?.is_some() => {
            Err(ApiError::invalid_params("Confirm a replacement through af alias save."))
        }
        "aliases.set" => prepare_set(call, params, controller),
        "aliases.remove" => {
            let all = params.optional_bool("all")? == Some(true);
            match (params.optional_str("name")?, all) {
                (Some(name), false) => {
                    call.target = format!("alias:{}", json!([name]));
                    call.reason = format!("Remove the shared alias “{name}”.");
                }
                (None, true) => {
                    call.target = "alias:[]".into();
                    call.reason = "Remove all shared aliases of this chat and of deleted chats.".into();
                }
                _ => return Err(ApiError::invalid_params("pass either name or all")),
            }
            Ok(call)
        }
        _ => Ok(call),
    }
}

fn prepare_set(
    mut call: AliasCall,
    params: &Params,
    controller: &Controller,
) -> Result<AliasCall, ApiError> {
    let name = normalize_name(params.required_str("name")?).map_err(ApiError::invalid_params)?;
    let text = |key| params.optional_str(key);
    let value = match (text("path")?, text("command")?) {
        (Some(path), None) => {
            let path = Path::new(path);
            if !path.is_absolute() {
                return Err(ApiError::invalid_params("path must be absolute"));
            }
            // The link keeps the real path, so it cannot be led elsewhere later
            // by a symlink that somebody swaps in.
            let path = path
                .canonicalize()
                .map_err(|error| ApiError::invalid_params(format!("{}: {error}", path.display())))?;
            call.outside = !internal_alias_path(controller, &call.project, &path);
            AliasValue::Path { path }
        }
        (None, Some(command)) => AliasValue::Command {
            command: command.trim().into(),
        },
        _ => return Err(ApiError::invalid_params("pass exactly one of path or command")),
    };
    let alias = Alias {
        audience: audience(&call, params, controller)?,
        name,
        value,
        owner: call.owner,
        project: call.project.clone(),
        set_at: unix_now(),
    };
    let (kind, shown, seen_by) = (alias.value.kind(), alias.value.text(), alias.audience_text());
    call.target = format!("alias:{}", json!([alias.name, kind, shown, seen_by]));
    if call.outside && call.target.len() > 512 {
        return Err(ApiError::invalid_params("a path outside the project is too long to approve"));
    }
    call.reason = format!("Share the {kind} alias “{}” with {seen_by}: {shown}", alias.name);
    call.alias = Some(alias);
    Ok(call)
}

fn prepare_suggested_save(
    mut call: AliasCall,
    params: &Params,
    controller: &Controller,
) -> Result<AliasCall, ApiError> {
    let owner = call.owner.ok_or_else(|| {
        ApiError::invalid_state("Only the chat that got the suggestion can save it.")
    })?;
    if ["path", "command", "visibility", "chats"]
        .iter()
        .any(|key| params.get(key).is_some())
    {
        return Err(ApiError::invalid_params(
            "Save the suggestion by giving its name.",
        ));
    }
    let name = normalize_name(params.required_str("name")?).map_err(ApiError::invalid_params)?;
    let confirm = params.optional_str("confirm")?;
    let value = controller
        .suggested_alias(owner)
        .ok_or_else(|| ApiError::invalid_state("This chat has no alias suggestion to save."))?;
    let place = controller
        .chat_place_of(owner)
        .ok_or_else(|| ApiError::not_found("Chat unavailable"))?;
    let shown = controller.aliases().visible(&place);
    let same_name = shown.iter().find(|alias| alias.name == name).copied();
    let same_body = same_name
        .filter(|alias| alias.value == value)
        .or_else(|| shown.iter().find(|alias| alias.value == value).copied());
    let mut alias = Alias {
        name,
        value,
        audience: Audience::Project,
        owner: Some(owner),
        project: call.project.clone(),
        set_at: unix_now(),
    };
    call.save = Some(if let Some(known) = same_body {
        SuggestedSave::Reuse(known.clone())
    } else if let Some(known) = same_name {
        if known.owner.is_some()
            && confirm
                .is_some_and(|token| controller.alias_replacement_confirmed(owner, token, known))
        {
            alias.owner = known.owner;
            alias.audience = known.audience.clone();
            SuggestedSave::Replace(known.clone())
        } else {
            SuggestedSave::Confirm(known.clone())
        }
    } else if confirm.is_some() {
        return Err(ApiError::conflict(
            "That alias is no longer present. Save the suggestion again with just a name.",
        ));
    } else {
        if controller
            .aliases()
            .in_project(&call.project)
            .iter()
            .any(|known| known.name == alias.name)
        {
            return Err(ApiError::conflict(
                "That name is reserved in this project. Choose another name.",
            ));
        }
        SuggestedSave::Create
    });
    let text = alias.value.text();
    let kind = alias.value.kind();
    let readers = alias.audience_text();
    call.target = format!("alias:{}", json!([alias.name, kind, text, readers]));
    call.reason = format!(
        "Share the suggested {kind} alias “{}” with {readers}: {text}",
        alias.name
    );
    if let Some(SuggestedSave::Replace(previous)) = &call.save {
        call.target = suggested_binding(&alias, Some(previous))?;
        call.reason = format!(
            "Replace the alias “{}” for {readers}. Previous {} from chat #{}: {}. Proposed {kind}: {text}",
            alias.name,
            previous.value.kind(),
            previous.owner.map_or(0, ThreadId::get),
            previous.value.text()
        );
    } else if call.target.len() > 512 {
        call.target = suggested_binding(&alias, None)?;
    }
    if let AliasValue::Path { path } = &alias.value {
        call.outside = !internal_alias_path(controller, &call.project, path);
    }
    call.alias = Some(alias);
    Ok(call)
}

fn internal_alias_path(controller: &Controller, project: &Path, path: &Path) -> bool {
    belongs_to_project(project, path)
        || controller.aliases().agent_scripts_dir(project).is_some_and(|root| path.starts_with(root))
}

fn suggested_binding(alias: &Alias, previous: Option<&Alias>) -> Result<String, ApiError> {
    use sha2::{Digest, Sha256};

    let content = serde_json::to_vec(&(&alias.value, alias.owner, &alias.audience, previous))
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let digest = format!("{:x}", Sha256::digest(content));
    Ok(format!(
        "alias:{}",
        json!([alias.name, digest, "suggested value", "its readers"])
    ))
}

fn audience(
    call: &AliasCall,
    params: &Params,
    controller: &Controller,
) -> Result<Audience, ApiError> {
    let chats = params.get("chats").and_then(Value::as_array);
    let visibility = params.optional_str("visibility")?;
    match (visibility.unwrap_or(if chats.is_some() { "chats" } else { "project" }), chats) {
        ("project", None) => Ok(Audience::Project),
        ("children" | "chats", _) if call.owner.is_none() => Err(ApiError::invalid_params(
            "only a chat can share an alias with some of the chats",
        )),
        ("children", None) => {
            let child = call
                .owner
                .and_then(|id| controller.thread(id))
                .is_some_and(|chat| chat.subagent.is_some());
            if child {
                return Err(ApiError::invalid_params(
                    "A subagent has no children. Share with the project or with named chats.",
                ));
            }
            Ok(Audience::Children)
        }
        ("chats", Some(chats)) if !chats.is_empty() => chats
            .iter()
            .map(|id| {
                let id = id.as_u64().map(ThreadId::new);
                // Chats elsewhere and missing chats get one answer, so this
                // does not tell which chats other projects have.
                id.filter(|id| {
                    controller
                        .chat_place_of(*id)
                        .is_some_and(|place| place.project == call.project)
                })
                .ok_or_else(|| ApiError::invalid_params("chats must name chats of this project"))
            })
            .collect::<Result<_, _>>()
            .map(Audience::Chats),
        _ => Err(ApiError::invalid_params(
            "visibility must be project, children, or chats with a list of thread IDs",
        )),
    }
}

fn alias_json(alias: &Alias, viewer: Option<ThreadId>, controller: &Controller) -> Value {
    let mut value = json!({
        "name": alias.name,
        "kind": alias.value.kind(),
        "value": alias.value.text(),
        "seen_by": alias.audience_text(),
        "owner": alias.owner
    });
    if let AliasValue::Path { path } = &alias.value {
        let link = viewer
            .and_then(|chat| controller.chat_place_of(chat))
            .and_then(|chat| controller.aliases().link(&chat, &alias.name));
        value["link"] = json!(link);
        value["missing"] = json!(!path.exists());
    }
    value
}

pub(super) fn dispatch(
    spec: &OperationSpec,
    call: AliasCall,
    params: &Params,
    controller: &mut Controller,
) -> Result<Value, ApiError> {
    match spec.id {
        "aliases.list" => {
            let scripts_dir = if params.optional_bool("scripts_dir")? == Some(true) {
                controller.ensure_agent_scripts_dir(&call.project).map_err(ApiError::store)?
            } else {
                controller.aliases().agent_scripts_dir(&call.project)
            };
            controller.refresh_aliases();
            let store = controller.aliases();
            let found = match call.owner.and_then(|id| controller.chat_place_of(id)) {
                Some(place) => store.visible(&place),
                None => store.in_project(&call.project),
            };
            let aliases = found
                .into_iter()
                .map(|alias| alias_json(alias, call.owner, controller))
                .collect::<Vec<_>>();
            Ok(json!({ "aliases": aliases, "scripts_dir": scripts_dir }))
        }
        "aliases.set" if call.save.is_some() => save_suggestion(call, controller),
        "aliases.set" => {
            let alias = call.alias.ok_or_else(|| ApiError::internal("alias was not prepared"))?;
            controller.set_alias(alias.clone()).map_err(ApiError::invalid_params)?;
            Ok(json!({ "alias": alias_json(&alias, call.owner, controller) }))
        }
        "aliases.remove" if params.optional_bool("all")? == Some(true) => {
            // The user clears the project. A chat clears what it may remove
            // one by one, so it cannot take names away from other chats.
            let kept = controller
                .aliases()
                .in_project(&call.project)
                .into_iter()
                .filter_map(|alias| alias.owner)
                .filter(|id| Some(*id) != call.owner && controller.chat_place_of(*id).is_some())
                .collect::<Vec<_>>();
            let chosen = |alias: &Alias| {
                call.owner.is_none() || alias.owner.is_some_and(|id| !kept.contains(&id))
            };
            let count =
                controller.remove_aliases(&call.project, chosen).map_err(ApiError::store)?;
            Ok(json!({ "removed": count > 0, "count": count }))
        }
        "aliases.remove" => {
            let name = params.required_str("name")?;
            let owners = controller
                .aliases()
                .in_project(&call.project)
                .into_iter()
                .filter(|alias| alias.name == name)
                .map(|alias| alias.owner)
                .collect::<Vec<_>>();
            // A chat removes its own alias, or one whose chat is gone.
            let gone = |owner: &Option<ThreadId>| {
                owner.is_some_and(|id| controller.chat_place_of(id).is_none())
            };
            let owner = match call.owner {
                Some(_) => owners
                    .iter()
                    .find(|owner| **owner == call.owner)
                    .or_else(|| owners.iter().find(|owner| gone(owner))),
                None if owners.len() > 1 => {
                    return Err(ApiError::invalid_state(
                        "Several chats use this name. Remove it in the project settings.",
                    ));
                }
                None => owners.first(),
            };
            let owner = *owner.ok_or_else(|| {
                ApiError::not_found(if owners.is_empty() {
                    "This alias does not exist."
                } else {
                    "Only the chat that added this alias or the user can remove it."
                })
            })?;
            let count = controller
                .remove_aliases(&call.project, |alias| alias.owner == owner && alias.name == name)
                .map_err(ApiError::store)?;
            Ok(json!({ "removed": true, "count": count }))
        }
        _ => Err(ApiError::method_not_found()),
    }
}

fn save_suggestion(mut call: AliasCall, controller: &mut Controller) -> Result<Value, ApiError> {
    let alias = call
        .alias
        .take()
        .ok_or_else(|| ApiError::internal("alias suggestion was not prepared"))?;
    let owner = call
        .owner
        .ok_or_else(|| ApiError::internal("alias suggestion has no chat"))?;
    let (alias, status) = match call.save {
        Some(SuggestedSave::Create) => {
            controller
                .set_alias(alias.clone())
                .map_err(ApiError::invalid_params)?;
            (alias, "created")
        }
        Some(SuggestedSave::Reuse(existing)) => (existing, "reused"),
        Some(SuggestedSave::Confirm(existing)) => {
            let confirm = if existing.owner.is_some() {
                Some(
                    controller
                        .offer_alias_replacement(owner, existing.clone())
                        .map_err(ApiError::internal)?,
                )
            } else {
                None
            };
            return Ok(json!({
                "alias": alias_json(&existing, call.owner, controller),
                "status": "confirm_replace",
                "confirm": confirm,
            }));
        }
        Some(SuggestedSave::Replace(existing)) => {
            let replaced = controller
                .replace_suggested_alias(&existing, alias.value, alias.set_at, owner)
                .map_err(ApiError::conflict)?;
            (replaced, "replaced")
        }
        None => return Err(ApiError::internal("alias save was not prepared")),
    };
    Ok(json!({ "alias": alias_json(&alias, call.owner, controller), "status": status }))
}

impl ApiServer {
    /// Whether a finished call gets [`Self::tool_reminder`]: the chat created
    /// a subagent, or wrote to a chat that is not its own child.
    pub(super) fn wants_reminder(
        caller: &Caller,
        operation: &str,
        params: &Params,
        controller: &Controller,
    ) -> Option<ThreadId> {
        let Caller::Parent { thread: sender, .. } = caller else {
            return None;
        };
        let wanted = match operation {
            "subagents.create" => true,
            "threads.send" | "subagents.send" => {
                let target = thread_id(params).ok()?;
                let parent = controller.thread(target)?.subagent.as_ref().map(|child| child.parent);
                parent != Some(*sender)
            }
            _ => false,
        };
        wanted.then_some(*sender)
    }

    /// One line with the tool groups this chat may use.
    pub(super) fn tool_reminder(&self, controller: &Controller, chat: ThreadId) -> String {
        const GROUPS: [&str; 10] = [
            "threads", "subagents", "issues", "aliases", "jobs", "skills", "mcp", "scripts",
            "queue", "workspace",
        ];
        let child = controller.thread(chat).is_some_and(|chat| chat.subagent.is_some());
        let usable = GROUPS
            .into_iter()
            .filter(|group| !(child && *group == "subagents"))
            .filter(|group| {
                catalog::grantable_group_operations(group)
                    .iter()
                    .any(|spec| self.chat_rule(controller, chat, spec.id) != PermissionRule::Block)
            })
            .collect::<Vec<_>>();
        format!("Your Akerflux tools: {}. See `af help`.", usable.join(", "))
    }
}
