//! Issues of a project. Every agent of the project reads them. All but
//! subagents also change them and their configuration. A subagent replies in
//! the issues that it was given.

use super::aliases::caller_project;
use super::storage::ProjectCall;
use super::*;
use crate::issues::{Author, Board, Cache, Change, Details, Entry, Executor, Issue, executors_text};

pub(super) fn prepare(
    caller: &Caller,
    spec: &OperationSpec,
    params: &Params,
    controller: &Controller,
) -> Result<ProjectCall, ApiError> {
    let subscription = matches!(spec.id, "issues.subscribe" | "issues.unsubscribe");
    if subscription && !matches!(caller, Caller::Parent { .. }) {
        return Err(ApiError::invalid_state("Issue subscriptions require a caller bound to a chat."));
    }
    let (project, chat) = caller_project(caller, params, controller)?;
    if subscription {
        let reason = if spec.id == "issues.subscribe" {
            "Wake this chat when its project issues change."
        } else {
            "Stop issue updates for this chat."
        };
        let action = spec.id.trim_start_matches("issues.");
        let target = format!("project:{}", json!(["issue", action]));
        return Ok(ProjectCall::new(project, target, reason.into()));
    }
    let child = chat
        .and_then(|id| controller.thread(id))
        .is_some_and(|chat| chat.subagent.is_some());
    if let Some(id) = chat.filter(|_| child) {
        let own = spec.id == "issues.reply"
            && params.optional_bool("ask")? != Some(true)
            && controller.issues().works_on(&project, params.required_u64("issue")?, id);
        if !own && !matches!(spec.id, "issues.list" | "issues.read" | "issues.executors") {
            return Err(ApiError::invalid_state(
                "A subagent reads issues and replies in the one it was given. Tell the chat that created you what to change.",
            ));
        }
    }
    let number = || Ok::<_, ApiError>(params.required_u64("issue")?.to_string());
    let text = |key| Ok::<_, ApiError>(params.optional_str(key)?.unwrap_or_default().to_owned());
    let mut chosen_by_user = false;
    let (part, reason) = match spec.id {
        "issues.create" => {
            let (title, category) = (text("title")?, params.optional_str("category")?);
            let executors = executors(params)?.unwrap_or_default();
            if executors.is_empty() {
                (title.clone(), format!("Create the issue “{title}”."))
            } else {
                chosen_by_user = controller.issues().user_chose_executors(&project, None, category);
                let who = executors_text(&executors);
                (
                    format!("{title}, for {}", short(&who)),
                    format!("Create the issue “{title}” for {who}."),
                )
            }
        }
        "issues.set_executors" => {
            let (issue, category) = place(params)?;
            chosen_by_user = controller.issues().user_chose_executors(&project, issue, category);
            let place = issue.map_or_else(
                || format!("the category {}", category.unwrap_or_default()),
                |id| format!("issue {id}"),
            );
            let who = match executors(params)?.unwrap_or_default() {
                list if list.is_empty() => "none of its own".into(),
                list => executors_text(&list),
            };
            (format!("{place}: {}", short(&who)), format!("Set the executors of {place}: {who}"))
        }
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
        "issues.edit" => {
            let title = text("title")?;
            if !caller.is_owner()
                && (chat.is_none()
                    || title.is_empty()
                    || ["text", "status", "category"].iter().any(|key| params.get(key).is_some()))
            {
                return Err(owner_action_required(spec.id));
            }
            let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&title));
            (format!("{} {}", number()?, &hash[..16]), format!("Edit issue {}.", number()?))
        }
        "issues.delete" => {
            if !caller.is_owner() && chat.is_none() {
                return Err(owner_action_required(spec.id));
            }
            (number()?, format!("Delete issue {}.", number()?))
        }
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
        _ => chosen_by_user,
    };
    // The user can change this without asking.
    call.set_by_user &= chat.is_some();
    Ok(call)
}

/// The issue or category that a call about executors names.
fn place(params: &Params) -> Result<(Option<u64>, Option<&str>), ApiError> {
    match (params.optional_u64("issue")?, params.optional_str("category")?) {
        place @ ((Some(_), None) | (None, Some(_))) => Ok(place),
        _ => Err(ApiError::invalid_params("pass either issue or category")),
    }
}

fn executors(params: &Params) -> Result<Option<Vec<Executor>>, ApiError> {
    let list = params.get("executors").filter(|list| !list.is_null()).cloned();
    let list = list.map(serde_json::from_value::<Vec<Executor>>).transpose();
    let mut list =
        list.map_err(|error| ApiError::invalid_params(format!("executors: {error}")))?;
    for entry in list.iter_mut().flatten() {
        entry.name = entry.name.trim().to_owned();
        entry.when = entry.when.take().map(|when| when.trim().to_owned());
    }
    Ok(list)
}

/// An approval target is short, so a long list is there with its hash.
fn short(who: &str) -> String {
    if who.len() <= 200 {
        return who.to_owned();
    }
    let hash = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(who));
    format!("{}… {}", who.chars().take(60).collect::<String>(), &hash[..16])
}

/// Who works on an issue or in a category, with the setup of each role.
fn who_json(
    controller: &Controller,
    project: &Path,
    issue: Option<&Issue>,
    category: Option<&str>,
) -> Result<Value, ApiError> {
    let store = controller.issues();
    let board = store.board(project).map_err(ApiError::invalid_state)?;
    let (from, list) = match (issue, category) {
        (Some(issue), _) => board.who(issue),
        (None, Some(category)) => {
            board.executors_of(category).map_or((None, &[][..]), |(name, list)| (Some(name), list))
        }
        _ => (None, &[][..]),
    };
    let contents = controller.project_contents(project);
    let entries = list
        .iter()
        .map(|entry| {
            let members = contents.members(&entry.name);
            let roles = members.iter().flatten().map(|(name, role)| {
                json!({ "name": name, "setup": role.map(|role| role.setup()) })
            });
            json!({
                "name": entry.name,
                "when": entry.when,
                "missing": members.is_none(),
                "how": contents.group(&entry.name).map(|group| &group.text),
                "roles": roles.collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "from": from.filter(|_| issue.is_some()),
        "category": issue.map_or(category, |issue| issue.category.as_deref()),
        "text": executors_text(list),
        "executors": entries,
        "by_user": store.user_chose_executors(project, issue.map(|issue| issue.id), category)
    }))
}

fn author_json(author: Option<&Author>) -> Value {
    author.map_or(Value::Null, |author| json!({ "chat": author.chat, "title": author.title }))
}

fn details_json(details: &Details, who: &Value) -> Value {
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
                "files": crate::issues::file_links(&entry.text).into_iter()
                    .filter(|link| link.path.starts_with(crate::issues::FILES))
                    .map(|link| details.folder.join(link.path))
                    .collect::<Vec<_>>(),
                "from": entry.from,
                "to": entry.to
            })
        })
        .collect::<Vec<_>>();
    json!({
        "issue": details.issue,
        "text": details.text,
        "replies": entries,
        "folder": details.folder,
        "who": who
    })
}

fn require_correction(result: Result<bool, String>) -> Result<(), ApiError> {
    if result.map_err(ApiError::invalid_state)? {
        return Ok(());
    }
    Err(ApiError::new(
        crate::api::error::codes::PERMISSION_DENIED,
        "permission_denied",
        "Only the chat that created an untouched issue can correct it. Ask the user.",
    )
    .with_details(json!({ "rule": "untouched issue creator" })))
}

fn issue_json(issue: &Issue) -> Value {
    json!({ "issue": issue })
}

fn on(controller: &Controller, project: &Path) -> Result<(), ApiError> {
    if controller.issues().enabled(project) {
        return Ok(());
    }
    Err(ApiError::invalid_state(if controller.issues().settings(project).enabled.is_some() {
        "Issues are turned off in this project. Use `af issue on` to turn them on."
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
        "issues.subscribe" | "issues.unsubscribe" => {
            let Caller::Parent { thread, .. } = caller else {
                return Err(ApiError::invalid_state("Issue subscriptions require a caller bound to a chat."));
            };
            let subscribe = spec.id == "issues.subscribe";
            controller.set_issue_subscription(*thread, project, subscribe).map_err(ApiError::store)?;
            Ok(json!({ "subscribed": subscribe }))
        }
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
            let who = who_json(controller, project, Some(&details.issue), None)?;
            Ok(details_json(&details, &who))
        }
        "issues.executors" | "issues.set_executors" => {
            on(controller, project)?;
            let (id, category) = place(params)?;
            let issue = |controller: &Controller| {
                let read = id.map(|id| controller.issues().read(project, id));
                let details = read.transpose().map_err(ApiError::not_found)?;
                Ok::<_, ApiError>(details.map(|details| details.issue))
            };
            let before = issue(controller)?;
            if spec.id == "issues.set_executors" {
                let list = executors(params)?.unwrap_or_default();
                let board = controller.issues().board(project).map_err(ApiError::invalid_state)?;
                let known = match (&before, category) {
                    (Some(issue), _) => board.who(issue).1,
                    (None, category) => category
                        .and_then(|category| board.executors_of(category))
                        .map_or(&[][..], |(_, list)| list),
                };
                controller
                    .check_executors(project, &list, known)
                    .map_err(ApiError::invalid_params)?;
                let by_user = caller.is_owner();
                match id {
                    Some(id) => {
                        let change = Change { executors: Some(list), by_user, ..Default::default() };
                        controller.change_issue(project, id, &change, author.as_ref()).map(drop)
                    }
                    None => controller.change_issues(|store| {
                        store.set_category_executors(project, category.unwrap_or_default(), list, by_user)
                    }),
                }
                .map_err(ApiError::invalid_params)?;
            }
            let who = who_json(controller, project, issue(controller)?.as_ref(), category)?;
            Ok(json!({ "who": who }))
        }
        "issues.create" => {
            let change = Change {
                title: text("title")?.map(|title| title.trim().to_owned()),
                text: text("text")?,
                status: text("status")?,
                category: text("category")?,
                executors: executors(params)?.filter(|list| !list.is_empty()),
                by_user: caller.is_owner(),
                ..Default::default()
            };
            controller
                .check_executors(project, change.executors.as_deref().unwrap_or_default(), &[])
                .map_err(ApiError::invalid_params)?;
            let issue = controller
                .create_issue(project, &change, author.as_ref().map(|author| author.chat))
                .map_err(ApiError::invalid_state)?;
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
            if edit && !caller.is_owner() {
                let creator = author.ok_or_else(|| owner_action_required(spec.id))?.chat;
                let title = params.required_str("title")?;
                require_correction(
                    controller.correct_issue(project, id, creator, Some(title)),
                )?;
                let details = controller.issues().read(project, id).map_err(ApiError::not_found)?;
                return Ok(issue_json(&details.issue));
            }
            let issue = match &author {
                Some(author) => controller.change_issue(project, id, &change, Some(author)),
                None => controller.change_issue_for_user(project, id, &change),
            };
            let issue = issue.map_err(ApiError::invalid_state)?;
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
            controller.reply_to_issue(project, id, entry, ask, &[]).map_err(ApiError::invalid_params)?;
            Ok(json!({ "replied": true }))
        }
        "issues.delete" => {
            on(controller, project)?;
            let id = params.required_u64("issue")?;
            let deleted = if caller.is_owner() {
                controller.remove_issue_for_user(project, id).map(|()| true)
            } else {
                let creator = author.ok_or_else(|| owner_action_required(spec.id))?.chat;
                controller.correct_issue(project, id, creator, None)
            };
            require_correction(deleted)?;
            Ok(json!({ "removed": true }))
        }
        "issues.set_board" => {
            on(controller, project)?;
            let board = params.get("board").cloned().unwrap_or_default();
            let board = serde_json::from_value::<Board>(board)
                .map_err(|error| ApiError::invalid_params(format!("board: {error}")))?;
            controller
                .set_issue_board(project, board, caller.is_owner(), author.map(|author| author.chat))
                .map_err(ApiError::invalid_state)?;
            let board = controller.issues().board(project).map_err(ApiError::invalid_state)?;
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
