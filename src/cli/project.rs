//! What a project gives its subagents: roles, groups, notes, the `.akerflux` folder
//! and worktrees. `skill show subagents` prints all of it after the guide, so
//! an agent meets it only when it starts to work with subagents.

use super::short::{rejected, rows, show, take_message, text};
use super::*;
use crate::project_storage::ModelSetup;

/// A chat has a project. For other callers it is the current folder.
pub(super) fn project_params(globals: &Globals) -> Value {
    if globals.grant.is_none() && std::env::var_os("AKERFLUX_GRANT").is_none() {
        json!({ "workspace": canonical_cli_folder() })
    } else {
        json!({})
    }
}

pub(super) fn command(globals: &Globals, name: &str, args: Vec<String>) -> Result<i32, CliError> {
    match name {
        "role" => role(globals, args),
        "group" => group(globals, args),
        "note" => note(globals, args),
        "shared" => shared(globals, args),
        _ => worktree(globals, args),
    }
}

fn origin(value: &Value) -> &'static str {
    if value["origin"] == "project" { crate::project_storage::FOLDER } else { "profile" }
}

/// One line for a role or group of `stored`.
fn setup_line(stored: &Value, item: &Value) -> String {
    let name = text(item, "name");
    let by_user = rows(stored, "by_user").any(|known| *known == name.as_str());
    let by_user = if by_user { ", set by the user" } else { "" };
    let mut what = if item["roles"].is_array() { members(item) } else { setup(item) };
    if item["roles"].is_array() && !setup(item).is_empty() {
        what = format!("{what}\tmodels {}", setup(item));
    }
    format!("{name}\t{what}\t{}{by_user}", origin(item))
}

fn members(group: &Value) -> String {
    rows(group, "roles").filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// The models of a role or group in priority order.
fn setup(item: &Value) -> String {
    let setups = serde_json::from_value::<Vec<ModelSetup>>(item["setups"].clone()).unwrap_or_default();
    match (setups.is_empty(), item["roles"].is_array()) {
        (false, _) => crate::project_storage::setups_line(&setups),
        // A server from before model lists keeps one connector, model and effort.
        (true, false) if item["connector"].is_string() => {
            ["connector", "model", "effort"].iter().filter_map(|key| item[*key].as_str()).collect::<Vec<_>>().join(", ")
        }
        (true, false) => "models of its group".into(),
        (true, true) => String::new(),
    }
}

/// Every `--setup "CONNECTOR, MODEL, EFFORT"`, in order.
fn take_setups(args: &mut Vec<String>) -> Result<Vec<ModelSetup>, CliError> {
    let mut setups = Vec::new();
    while let Some(line) = take_value(args, "--setup")? {
        setups.push(ModelSetup::parse(&line).map_err(CliError::Usage)?);
    }
    Ok(setups)
}

fn role(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = project_params(globals);
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    match action.as_str() {
        "set" => {
            let setups = take_setups(&mut args)?;
            let none = take_switch(&mut args, "--no-models");
            let keep = take_switch(&mut args, "--keep-models");
            let mut first = json!({});
            for key in ["model", "effort"] {
                if let Some(value) = take_value(&mut args, &format!("--{key}"))? {
                    first[key] = json!(value);
                }
            }
            let name = take_positional(&mut args, "role name")?;
            params["name"] = json!(name);
            let usage = "Use `af role set NAME CONNECTOR [--model M] [--effort E] [RULES]`, \
                         `af role set NAME --setup \"CONNECTOR, MODEL, EFFORT\"... [RULES]` \
                         or `af role set NAME --no-models|--keep-models [RULES]`.";
            if setups.is_empty() && !none && !keep {
                params["connector"] = json!(take_positional(&mut args, "connector")?);
                if let Some(object) = first.as_object() {
                    for (key, value) in object {
                        params[key] = value.clone();
                    }
                }
            } else if first != json!({}) || (none || keep) && !setups.is_empty() || none && keep {
                return Err(CliError::Usage(usage.into()));
            } else if !keep {
                params["setups"] = json!(setups);
            }
            if let Some(rules) = take_message(args)? {
                params["rules"] = json!(rules);
            }
            let value = call(globals, "storage.set_role", params)?;
            show(globals, &value, |value| {
                for role in rows(value, "roles").filter(|role| role["name"] == name.as_str()) {
                    println!("{}", setup_line(value, role));
                    if role["origin"] == "project" {
                        println!("The role in .akerflux comes first, so this one is not used now.");
                    }
                }
            });
        }
        "rm" => {
            let name = take_positional(&mut args, "role name")?;
            ensure_positional(&args, 0, "role rm takes one role name")?;
            params["name"] = json!(name);
            let value = call(globals, "storage.remove_role", params)?;
            show(globals, &value, |_| println!("{name}\tremoved"));
        }
        action => {
            let name = (action != "list").then(|| action.to_owned());
            ensure_positional(&args, 0, "Use `af role set NAME CONNECTOR [RULES]` to add a role. `af role set --help` shows more.")?;
            let value = call(globals, "storage.list", params)?;
            let found = rows(&value, "roles")
                .filter(|role| name.as_ref().is_none_or(|name| role["name"] == name.as_str()))
                .cloned()
                .collect::<Vec<_>>();
            if let Some(name) = name.as_ref().filter(|_| found.is_empty()) {
                return Err(rejected(format!("There is no role `{name}`. `af role` lists them.")));
            }
            let found = json!({ "roles": found, "by_user": value["by_user"] });
            show(globals, &found, |value| {
                for role in rows(value, "roles") {
                    println!("{}", setup_line(value, role));
                    if name.is_some() {
                        println!("{}", text(role, "rules"));
                    }
                }
            });
        }
    }
    Ok(0)
}

fn group(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = project_params(globals);
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    let print = |value: &Value, name: Option<&str>| {
        for group in rows(value, "groups").filter(|group| name.is_none_or(|name| group["name"] == name)) {
            println!("{}", setup_line(value, group));
        }
    };
    match action.as_str() {
        "set" => {
            let setups = take_setups(&mut args)?;
            let none = take_switch(&mut args, "--no-models");
            if none && !setups.is_empty() {
                return Err(CliError::Usage("Pass either --no-models or one or more --setup options.".into()));
            }
            let name = take_positional(&mut args, "group name")?;
            // Names of roles have no spaces, so the text starts where they end.
            let is_role = |arg: &String| crate::project_storage::check_role_name(arg).is_ok();
            let count = args.iter().take_while(|arg| is_role(arg)).count();
            if count == 0 {
                return Err(CliError::Usage(
                    "Use `af group set NAME ROLE... [--setup \"CONNECTOR, MODEL, EFFORT\"]... [\"HOW THEY WORK TOGETHER\"]`."
                        .into(),
                ));
            }
            let roles = args.drain(..count).collect::<Vec<_>>();
            params["name"] = json!(name);
            params["roles"] = json!(roles);
            if none || !setups.is_empty() {
                params["setups"] = json!(setups);
            }
            if let Some(text) = take_message(args)? {
                params["text"] = json!(text);
            }
            let value = call(globals, "storage.set_group", params)?;
            show(globals, &value, |value| print(value, Some(&name)));
        }
        "rm" => {
            let name = take_positional(&mut args, "group name")?;
            ensure_positional(&args, 0, "group rm takes one group name")?;
            params["name"] = json!(name);
            let value = call(globals, "storage.remove_group", params)?;
            show(globals, &value, |_| println!("{name}\tremoved"));
        }
        action => {
            let name = (action != "list").then_some(action);
            ensure_positional(&args, 0, "Use `af group set NAME ROLE... [TEXT]` to add a group.")?;
            let value = call(globals, "storage.list", params)?;
            let found = rows(&value, "groups").find(|group| name.is_some_and(|name| group["name"] == name));
            if let Some(name) = name.filter(|_| found.is_none()) {
                return Err(rejected(format!("There is no group `{name}`. `af group` lists them.")));
            }
            let how = found.map(|group| text(group, "text"));
            let shown = json!({
                "groups": found.map_or_else(|| value["groups"].clone(), |group| json!([group])),
                "by_user": value["by_user"]
            });
            show(globals, &shown, |value| {
                print(value, name);
                if let Some(how) = how {
                    println!("{how}");
                }
            });
        }
    }
    Ok(0)
}

fn note(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = project_params(globals);
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    match action.as_str() {
        "list" => {
            ensure_positional(&args, 0, "note list takes no arguments")?;
            let value = call(globals, "storage.list", params)?;
            let notes = json!({ "notes": value["notes"] });
            show(globals, &notes, |value| {
                rows(value, "notes")
                    .for_each(|note| println!("{}\t{}", text(note, "text"), origin(note)));
            });
        }
        "add" | "rm" => {
            let note = take_positional(&mut args, "note")?;
            ensure_positional(&args, 0, "Put the note in quotes.")?;
            params["text"] = json!(note);
            let operation = if action == "add" { "storage.add_note" } else { "storage.remove_note" };
            let value = call(globals, operation, params)?;
            show(globals, &value, |value| match value["removed"].as_str() {
                Some(removed) => println!("removed\t{removed}"),
                None => println!("added\t{}", note.trim()),
            });
        }
        _ => return Err(CliError::Usage("note takes add \"TEXT\" or rm \"BEGINNING\"".into())),
    }
    Ok(0)
}

fn shared(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = project_params(globals);
    let operation = match args.first().map(String::as_str) {
        None => "storage.list",
        // For the user of a host without a window. Agents are refused.
        Some(action @ ("allow" | "deny")) => {
            params["allowed"] = json!(action == "allow");
            args.remove(0);
            "storage.allow"
        }
        Some("approve") => {
            args.remove(0);
            params["file"] = json!(take_positional(&mut args, "file")?);
            params["hash"] = json!(take_positional(&mut args, "hash")?);
            "storage.approve"
        }
        Some(_) => return Err(CliError::Usage("shared takes no arguments".into())),
    };
    ensure_positional(&args, 0, "unexpected arguments")?;
    let value = call(globals, operation, params)?;
    show(globals, &value["folder"], |folder| {
        if folder["allowed"] == false {
            println!(
                "The user has not allowed .akerflux in this project. They can allow it in the project settings."
            );
        } else if rows(folder, "files").next().is_none() {
            println!("The user allows .akerflux in this project. It has no files yet.");
        }
        for file in rows(folder, "files") {
            println!("{}\t{}", text(file, "file"), review(file));
        }
    });
    Ok(0)
}

fn review(file: &Value) -> String {
    match file["review"].as_str() {
        Some("in_use") => "in use".into(),
        Some("unusable") => format!("not usable: {}", text(file, "problem")),
        _ => format!("waiting for the user\t{}", text(file, "hash")),
    }
}

fn worktree_line(row: &Value) -> String {
    let chat = match row["title"].as_str() {
        Some(title) => format!("#{} {title}", row["chat"]),
        None => "chat deleted".into(),
    };
    format!("{}\t{}\t{chat}\t{}", text(row, "name"), text(row, "status"), text(row, "path"))
}

/// Asks for the list until the host has finished what it was told to do.
fn settled(
    client: &mut Client,
    params: &Value,
    mut value: Value,
    busy: impl Fn(&Value) -> bool,
) -> Result<Value, CliError> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while busy(&value) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(150));
        value = client.call("worktrees.list", params.clone()).map_err(CliError::from_rpc)?;
    }
    Ok(value)
}

fn worktree(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let base = project_params(globals);
    let mut params = base.clone();
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    match action.as_str() {
        "list" => {
            ensure_positional(&args, 0, "worktree list takes no arguments")?;
            let mut client = open_client(globals)?;
            params["check"] = json!(true);
            let value = client.call("worktrees.list", params).map_err(CliError::from_rpc)?;
            let value = settled(&mut client, &base, value, |value| value["checking"] == true)?;
            show(globals, &value, |value| {
                rows(value, "worktrees").for_each(|row| println!("{}", worktree_line(row)));
            });
        }
        "rm" => {
            let name = take_positional(&mut args, "worktree name")?;
            ensure_positional(&args, 0, "worktree rm takes one name")?;
            params["name"] = json!(name);
            let mut client = open_client(globals)?;
            let value = client.call("worktrees.remove", params).map_err(CliError::from_rpc)?;
            let is_it = |row: &&Value| row["name"] == name.as_str();
            let value = settled(&mut client, &base, value, |value| {
                rows(value, "worktrees").find(is_it).is_some_and(|row| row["busy"] == true)
            })?;
            let left = rows(&value, "worktrees").find(is_it);
            if let Some(problem) = left.and_then(|row| row["problem"].as_str()) {
                return Err(rejected(problem.to_owned()));
            }
            show(globals, &value, |_| println!("{name}\tremoved"));
        }
        "clean" => {
            let remove = take_switch(&mut args, "--remove");
            if let Some(days) = take_value(&mut args, "--days")? {
                params["days"] = json!(parse_u64(&days, "days")?);
            }
            ensure_positional(&args, 0, "worktree clean takes --days N and --remove")?;
            params["remove"] = json!(remove);
            let mut client = open_client(globals)?;
            let value = client.call("worktrees.clean", params).map_err(CliError::from_rpc)?;
            let busy = |value: &Value| value["cleaning"]["busy"] == true;
            let value = settled(&mut client, &base, value, busy)?;
            show(globals, &value["cleaning"], |cleaning| print_cleaning(cleaning));
        }
        "protect" => {
            let answer = take_positional(&mut args, "on or off")?;
            ensure_positional(&args, 0, "worktree protect takes on or off")?;
            params["on"] = json!(match answer.as_str() {
                "on" => true,
                "off" => false,
                _ => return Err(CliError::Usage("worktree protect takes on or off".into())),
            });
            let value = call(globals, "worktrees.protect", params)?;
            show(globals, &value, |value| println!("{}", main_checkout(value)));
        }
        _ => {
            let usage = "worktree takes rm NAME, clean, or protect on|off";
            return Err(CliError::Usage(usage.into()));
        }
    }
    Ok(0)
}

fn main_checkout(value: &Value) -> String {
    format!("The main checkout is {} for agents in worktrees.", text(value, "main_checkout"))
}

fn print_cleaning(cleaning: &Value) {
    let removed = cleaning["removed"] == true;
    let mut total = 0;
    for folder in rows(cleaning, "folders") {
        let bytes = folder["bytes"].as_u64().unwrap_or(0);
        total += bytes;
        println!(
            "{}\t{}\tunused for {} days",
            text(folder, "path"),
            crate::worktrees::size_text(bytes),
            folder["unused_days"]
        );
    }
    let count = rows(cleaning, "folders").count();
    let (days, size) = (&cleaning["days"], crate::worktrees::size_text(total));
    match (count, removed) {
        (0, _) => println!("No build folder is unused for {days} days."),
        (_, true) => println!("{size} removed"),
        (_, false) => println!("{size} in total. Nothing was removed. Add --remove to delete them."),
    }
    if let Some(problem) = cleaning["problem"].as_str() {
        println!("{problem}");
    }
}

/// What the project of the calling chat has for subagents. Without a host the
/// guide is still useful, so this stays silent about failures.
pub(super) fn overview(globals: &Globals) -> String {
    if globals.grant.is_none() && std::env::var_os("AKERFLUX_GRANT").is_none() {
        return String::new();
    }
    let Ok(mut client) = open_client(globals) else {
        return String::new();
    };
    let mut ask = |operation| client.call(operation, json!({})).unwrap_or_default();
    let (stored, aliases, worktrees) = (ask("storage.list"), ask("aliases.list"), ask("worktrees.list"));
    let mut parts = Vec::new();
    let mut add = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            parts.push(format!("{title}\n\n{}", lines.join("\n")));
        }
    };
    let roles = rows(&stored, "roles").map(|role| {
        let rules = text(role, "rules").replace('\n', " ");
        let rules = if rules.is_empty() { String::new() } else { format!(". Rules: {rules}") };
        format!("- `{}`: {}{rules}", text(role, "name"), setup(role))
    });
    add("Roles, for `af new ROLE \"TITLE\" \"TASK\"`. A child gets the rules by itself:", roles.collect());
    let groups = rows(&stored, "groups").map(|group| {
        let how = text(group, "text").replace('\n', " ");
        let models = setup(group);
        let models = if models.is_empty() { String::new() } else { format!(". Models: {models}") };
        format!("- `{}`: {}{models}. {how}", text(group, "name"), members(group))
    });
    add("Groups of roles that work on an issue together:", groups.collect());
    let notes = rows(&stored, "notes").map(|note| format!("- {}", text(note, "text")));
    add("Notes that every new child gets by itself:", notes.collect());
    let docs = rows(&stored, "docs").filter_map(Value::as_str).map(|path| format!("- {path}"));
    add("Docs:", docs.collect());
    let shared = rows(&aliases, "aliases").map(|alias| {
        let value = alias["link"].as_str().map_or_else(|| text(alias, "value"), |link| {
            format!("{link} -> {}", text(alias, "value"))
        });
        format!("- `{}` ({}): {value}", text(alias, "name"), text(alias, "kind"))
    });
    add("Shared paths and commands:", shared.collect());
    if stored["folder"]["allowed"] == true {
        let mut lines = vec![format!(
            "The user allows `{}` in the project, for roles, notes, docs and skills that travel with the repository.",
            crate::project_storage::FOLDER
        )];
        let waiting = rows(&stored["folder"], "files").filter(|file| file["review"] != "in_use");
        lines.extend(waiting.map(|file| format!("- {}: not in use, see `af shared`", text(file, "file"))));
        add("Shared folder:", lines);
    }
    let trees = rows(&worktrees, "worktrees").map(|row| format!("- {}", worktree_line(row).replace('\t', ", ")));
    let mut trees = trees.collect::<Vec<_>>();
    if worktrees["main_checkout"] == "writable"
        || (!trees.is_empty() && worktrees["main_checkout"] == "read-only")
    {
        trees.insert(0, main_checkout(&worktrees));
    }
    add("Worktrees:", trees);
    if parts.is_empty() {
        return "\n# This project\n\nIt has no roles, notes or shared paths yet.\n".into();
    }
    format!("\n# This project\n\n{}\n", parts.join("\n\n"))
}
