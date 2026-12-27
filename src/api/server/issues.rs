//! Issues of a project. Every agent of the project reads them. All but
//! subagents also change them and their configuration. A subagent replies in
//! the issues that it was given.

use super::aliases::caller_project;
use super::storage::ProjectCall;
use super::*;
use crate::issues::{Author, Board, Cache, Change, Details, Entry, Issue};

pub(super) fn prepare(
    caller: &Caller,
    spec: &OperationSpec,
    params: &Params,
    controller: &Controller,
) -> Result<ProjectCall, ApiError> {
    let (project, chat) = caller_project(caller, params, controller)?;
    let child = chat
        .and_then(|id| controller.thread(id))
        .is_some_and(|chat| chat.subagent.is_some());
    if let Some(id) = chat.filter(|_| child) {
        let own = spec.id == "issues.reply"
            && params.optional_bool("ask")? != Some(true)
            && controller.issues().works_on(&project, params.required_u64("issue")?, id);
        if !own && !matches!(spec.id, "issues.list" | "issues.read") {
            return Err(ApiError::invalid_state(
                "A subagent reads issues and replies in the one it was given. Tell the chat that created you what to change.",
            ));
        }
    }
    let number = || Ok::<_, ApiError>(params.required_u64("issue")?.to_string());
    let text = |key| Ok::<_, ApiError>(params.optional_str(key)?.unwrap_or_default().to_owned());
    let (part, reason) = match spec.id {
        "issues.create" => (text("title")?, format!("Create the issue “{}”.", text("title")?)),
        "issues.move" => {
            let status = params.optional_str("status")?.map(|status| format!("status {status}"));
            let category = params.optional_str("category")?.map(|category| format!("category {category}"));
            let chat = params.optional_u64("chat")?.map(|chat| format!("chat {chat}"));
            let place = [status, category, chat].into_iter().flatten().collect::<Vec<_>>().join(", ");
            (format!("{} {place}", number()?), format!("Move issue {}: {place}.", number()?))
        }
        "issues.reply" => {
            let reply = text("text")?;
            let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&reply));
            let shown = reply.chars().take(200).collect::<String>();
            (
                format!("{} {}", number()?, &hash[..16]),
                format!("Reply to issue {}: {shown}", number()?),
            )
        }
        "issues.edit" | "issues.delete" => (number()?, format!("Change issue {}.", number()?)),
        "issues.set_board" => {
            let board = params.get("board").map(ToString::to_string).unwrap_or_default();
            let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&board));
            let shown = board.chars().take(300).collect::<String>();
            (hash[..16].to_owned(), format!("Set the statuses and categories of issues: {shown}"))
        }
        "issues.configure" => {
            let state = match params.optional_bool("enabled")? {
                Some(true) => "on",
                Some(false) => "off",
                None => "unchanged",
            };
            let folder = params.optional_str("folder")?;
            let place = match folder {
                None => String::new(),
                Some("") => ", in the profile".into(),
                Some(folder) => format!(", in {folder}"),
            };
            (format!("{state}{place}"), format!("Set the issues of the project: {state}{place}."))
        }
        _ => {
            return Ok(ProjectCall::new(
                project,
                "project:[]".into(),
                "Read the issues of the project.".into(),
            ));
        }
    };
    let action = spec.id.trim_start_matches("issues.");
    let target = format!("project:{}", json!(["issue", action, part]));
    if target.len() > 512 {
        return Err(ApiError::invalid_params("the text is too long"));
    }
    let by_user = controller.issues().settings(&project).set_by_user;
    let mut call = ProjectCall::new(project, target, reason);
    call.set_by_user = match spec.id {
        "issues.configure" => by_user.settings,
        "issues.set_board" => by_user.board,
        _ => false,
    };
    // The user can change this without asking.
    call.set_by_user &= chat.is_some();
    Ok(call)
}

fn author_json(author: Option<&Author>) -> Value {
    author.map_or(Value::Null, |author| json!({ "chat": author.chat, "title": author.title }))
}

fn details_json(details: &Details) -> Value {
    let entries = details
        .entries
        .iter()
        .map(|entry| {
            json!({
                "at": entry.at,
                "author": author_json(entry.author.as_ref()),
                "text": entry.text,
                "work": author_json(entry.work.as_ref()),
                "commit": entry.commit,
                "from": entry.from,
                "to": entry.to
            })
        })
        .collect::<Vec<_>>();
    json!({
        "issue": details.issue,
        "text": details.text,
        "replies": entries,
        "folder": details.folder
    })
}

fn issue_json(issue: &Issue) -> Value {
    json!({ "issue": issue })
}

fn on(controller: &Controller, project: &Path) -> Result<(), ApiError> {
    if controller.issues().enabled(project) {
        return Ok(());
    }
    Err(ApiError::invalid_state(if controller.issues().settings(project).enabled.is_some() {
        "Issues are turned off in this project. Turn them on only when the user asks for it."
    } else {
        "This project has no issues. `af issue new` creates the first one."
    }))
}

/// The chat of the project that does the work.
fn work(
    params: &Params,
    project: &Path,
    controller: &Controller,
) -> Result<Option<Author>, ApiError> {
    let Some(id) = params.optional_u64("chat")?.map(ThreadId::new) else { return Ok(None) };
    // Chats elsewhere and missing chats get one answer.
    let found = controller.project_of(id).is_some_and(|found| found == project);
    let work = controller.issue_author(id).filter(|_| found);
    work.map(Some).ok_or_else(|| ApiError::invalid_params("chat must be a chat of this project"))
}

pub(super) fn dispatch(
    spec: &OperationSpec,
    call: &ProjectCall,
    caller: &Caller,
    params: &Params,
    controller: &mut Controller,
) -> Result<Value, ApiError> {
    let project = call.project();
    let text = |key| Ok::<_, ApiError>(params.optional_str(key)?.map(ToOwned::to_owned));
    let author = match caller {
        Caller::Parent { thread, .. } => controller.issue_author(*thread),
        _ => None,
    };
    match spec.id {
        "issues.list" => {
            let settings = controller.issues().settings(project);
            let enabled = controller.issues().enabled(project);
            let listing = if enabled {
                controller
                    .issues()
                    .list(project, &mut Cache::new())
                    .map_err(ApiError::invalid_state)?
            } else {
                Default::default()
            };
            Ok(json!({
                "enabled": enabled,
                "turned_off": settings.enabled == Some(false),
                "folder": settings.folder,
                "board": listing.board,
                "issues": listing.issues,
                "set_by_user": settings.set_by_user
            }))
        }
        "issues.read" => {
            on(controller, project)?;
            let details = controller
                .issues()
                .read(project, params.required_u64("issue")?)
                .map_err(ApiError::not_found)?;
            Ok(details_json(&details))
        }
        "issues.create" => {
            let change = Change {
                title: text("title")?.map(|title| title.trim().to_owned()),
                text: text("text")?,
                status: text("status")?,
                category: text("category")?,
                ..Default::default()
            };
            let issue =
                controller.create_issue(project, &change).map_err(ApiError::invalid_state)?;
            Ok(issue_json(&issue))
        }
        "issues.move" | "issues.edit" => {
            on(controller, project)?;
            let edit = spec.id == "issues.edit";
            let change = Change {
                status: text("status")?,
                category: text("category")?,
                work: if edit { None } else { work(params, project, controller)? },
                title: if edit { text("title")? } else { None },
                text: if edit { text("text")? } else { None },
                ..Default::default()
            };
            if change.status.is_none() && change.category.is_none() && change.work.is_none() && !edit {
                return Err(ApiError::invalid_params("pass status, category or chat"));
            }
            let id = params.required_u64("issue")?;
            let issue = controller
                .change_issues(|store| store.change(project, id, &change, author.as_ref()))
                .map_err(ApiError::invalid_state)?;
            Ok(issue_json(&issue))
        }
        "issues.reply" => {
            on(controller, project)?;
            let work = work(params, project, controller)?;
            let ask = params.optional_bool("ask")? == Some(true);
            let entry = Entry {
                author,
                text: params.required_str("text")?.to_owned(),
                work,
                commit: text("commit")?,
                ..Default::default()
            };
            let id = params.required_u64("issue")?;
            controller
                .change_issues(|store| store.reply(project, id, entry, ask))
                .map_err(ApiError::invalid_params)?;
            Ok(json!({ "replied": true }))
        }
        "issues.delete" => {
            on(controller, project)?;
            let id = params.required_u64("issue")?;
            controller
                .change_issues(|store| store.remove(project, id))
                .map_err(ApiError::invalid_state)?;
            Ok(json!({ "removed": true }))
        }
        "issues.set_board" => {
            on(controller, project)?;
            let board = params.get("board").cloned().unwrap_or_default();
            let board = serde_json::from_value::<Board>(board)
                .map_err(|error| ApiError::invalid_params(format!("board: {error}")))?;
            let board = controller
                .change_issues(|store| {
                    store.set_board(project, board, caller.is_owner())?;
                    store.board(project)
                })
                .map_err(ApiError::invalid_state)?;
            Ok(json!({ "board": board }))
        }
        "issues.configure" => {
            let enabled = params.optional_bool("enabled")?;
            let folder = text("folder")?;
            controller
                .change_issues(|store| {
                    store.configure(project, enabled, folder.as_deref().map(Path::new), caller.is_owner())
                })
                .map_err(ApiError::invalid_params)?;
            let settings = controller.issues().settings(project);
            Ok(json!({ "enabled": settings.enabled == Some(true), "folder": settings.folder }))
        }
        _ => Err(ApiError::method_not_found()),
    }
}
