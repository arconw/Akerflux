//! `af issue`: the task list that the agents of a project share with the user.

use super::project::project_params;
use super::short::{rows, show, take_message, text};
use super::*;

const USAGE: &str = "Use `af issue`, or `af issue new|read|subscribe|unsubscribe|move|reply|rename|delete|who|board|on|off`.";

pub(super) fn command(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = project_params(globals);
    let action = if args.is_empty() || args[0].starts_with('-') {
        "list".into()
    } else {
        args.remove(0)
    };
    let mut take = |args: &mut Vec<String>, key: &str| {
        let value = take_value(args, &format!("--{key}"))?;
        if let Some(value) = value {
            params[key] = json!(value);
        }
        Ok::<_, CliError>(())
    };
    match action.as_str() {
        "list" => {
            let all = take_switch(&mut args, "--all");
            let category = take_value(&mut args, "--category")?;
            ensure_positional(&args, 0, USAGE)?;
            let mut value = call(globals, "issues.list", params)?;
            if let Some(category) = category.map(|category| category.to_lowercase())
                && let Some(issues) = value["issues"].as_array_mut()
            {
                issues.retain(|issue| {
                    issue["category"].as_str().is_some_and(|name| name.to_lowercase() == category)
                });
            }
            show(globals, &value, |value| list(value, all));
        }
        "new" => {
            take(&mut args, "status")?;
            take(&mut args, "category")?;
            let mut who = Vec::new();
            while let Some(entry) = take_value(&mut args, "--who")? {
                who.push(executor(&entry));
            }
            if !who.is_empty() {
                params["executors"] = json!(who);
            }
            params["title"] = json!(take_positional(&mut args, "title")?);
            if let Some(text) = take_message(args)? {
                params["text"] = json!(text.trim_end());
            }
            let value = call(globals, "issues.create", params)?;
            show(globals, &value, |value| {
                let issue = &value["issue"];
                println!("{}\t{}\t{}", issue["id"], text(issue, "status"), text(issue, "title"));
            });
        }
        "read" => {
            params["issue"] = json!(number(&mut args)?);
            ensure_positional(&args, 0, "issue read takes one number")?;
            let value = call(globals, "issues.read", params)?;
            show(globals, &value, print_issue);
        }
        action @ ("subscribe" | "unsubscribe") => {
            ensure_positional(&args, 0, USAGE)?;
            let value = call(globals, &format!("issues.{action}"), json!({}))?;
            show(globals, &value, |value| {
                if value["subscribed"] == true {
                    println!("Subscribed to issue changes");
                } else {
                    println!("Unsubscribed from issue changes");
                }
            });
        }
        "move" => {
            take(&mut args, "category")?;
            if let Some(chat) = take_value(&mut args, "--chat")? {
                params["chat"] = json!(chat_id(&chat)?);
            }
            params["issue"] = json!(number(&mut args)?);
            if !args.is_empty() {
                params["status"] = json!(args.remove(0));
            }
            ensure_positional(&args, 0, "Put the status in quotes.")?;
            let value = call(globals, "issues.move", params)?;
            show(globals, &value, |value| {
                let issue = &value["issue"];
                let category = issue["category"].as_str().map(|category| format!("\t{category}"));
                let status = text(issue, "status");
                println!("{}\t{status}{}", issue["id"], category.unwrap_or_default());
            });
        }
        "reply" => {
            take(&mut args, "commit")?;
            if let Some(chat) = take_value(&mut args, "--chat")? {
                params["chat"] = json!(chat_id(&chat)?);
            }
            if take_switch(&mut args, "--ask") {
                params["ask"] = json!(true);
            }
            let issue = number(&mut args)?;
            params["issue"] = json!(issue);
            let reply = take_message(args)?;
            params["text"] = json!(reply.ok_or_else(|| CliError::Usage("missing text".into()))?);
            let value = call(globals, "issues.reply", params)?;
            show(globals, &value, |_| println!("{issue}\treplied"));
        }
        "rename" => {
            params["issue"] = json!(number(&mut args)?);
            params["title"] = json!(take_positional(&mut args, "new title")?);
            ensure_positional(&args, 0, "Use `af issue rename NUMBER \"NEW TITLE\"`.")?;
            let value = call(globals, "issues.edit", params)?;
            show(globals, &value, |value| {
                let issue = &value["issue"];
                println!("{}\t{}", issue["id"], text(issue, "title"));
            });
        }
        "delete" => {
            let issue = number(&mut args)?;
            ensure_positional(&args, 0, "Use `af issue delete NUMBER`.")?;
            params["issue"] = json!(issue);
            let value = call(globals, "issues.delete", params)?;
            show(globals, &value, |_| println!("{issue}\tdeleted"));
        }
        "who" => return who(globals, params, args),
        "board" => {
            let value = match take_message(args)? {
                Some(board) => {
                    params["board"] = serde_json::from_str(&board)
                        .map_err(|error| CliError::Usage(format!("the board is not JSON: {error}")))?;
                    call(globals, "issues.set_board", params)?
                }
                None => {
                    let value = call(globals, "issues.list", params)?;
                    json!({
                        "enabled": value["enabled"],
                        "board": value["board"],
                        "set_by_user": value["set_by_user"]
                    })
                }
            };
            show(globals, &value, |value| {
                let board = &value["board"];
                for status in rows(board, "statuses") {
                    let folded = if status["folded"] == true { "\tfolded" } else { "" };
                    let rule = status["rule"].as_str().map(|rule| format!("\t{rule}"));
                    println!("{}{folded}{}", text(status, "name"), rule.unwrap_or_default());
                }
                let categories = rows(board, "categories").filter_map(Value::as_str).collect::<Vec<_>>();
                if !categories.is_empty() {
                    println!("Categories: {}", categories.join(", "));
                }
                if let Some(mark) = board["mark"].as_str() {
                    println!("Mark for `reply --ask`: {mark}");
                }
                if value["set_by_user"]["board"] == true {
                    println!("The user set this by hand.");
                }
            });
        }
        switch @ ("on" | "off") => {
            take(&mut args, "folder")?;
            ensure_positional(&args, 0, "Use `af issue on [--folder FOLDER]` or `af issue off`.")?;
            params["enabled"] = json!(switch == "on");
            let value = call(globals, "issues.configure", params)?;
            show(globals, &value, |value| {
                println!("{switch}\t{}", value["folder"].as_str().unwrap_or("Akerflux profile"));
            });
        }
        _ => return Err(CliError::Usage(USAGE.into())),
    }
    Ok(0)
}

/// `NAME`, or `NAME=CONDITION`.
fn executor(entry: &str) -> Value {
    match entry.split_once('=') {
        Some((name, when)) => json!({ "name": name, "when": when }),
        None => json!({ "name": entry }),
    }
}

fn who(globals: &Globals, mut params: Value, mut args: Vec<String>) -> Result<i32, CliError> {
    let clear = take_switch(&mut args, "--clear");
    let category = take_value(&mut args, "--category")?;
    let place = match &category {
        Some(category) => {
            params["category"] = json!(category);
            category.clone()
        }
        None => {
            let issue = number(&mut args)?;
            params["issue"] = json!(issue);
            issue.to_string()
        }
    };
    if clear {
        ensure_positional(&args, 0, "Pass names or --clear, not both.")?;
    }
    let set = clear || !args.is_empty();
    if set {
        params["executors"] = args.iter().map(|entry| executor(entry)).collect();
    }
    let operation = if set { "issues.set_executors" } else { "issues.executors" };
    let value = call(globals, operation, params)?;
    show(globals, &value, |value| {
        let who = &value["who"];
        if set && !clear {
            println!("{place}\t{}", text(who, "text"));
        } else {
            print_who(who);
        }
    });
    Ok(0)
}

fn print_who(who: &Value) {
    if let Some(category) = who["from"].as_str() {
        println!("From {category}");
    }
    let mut default = false;
    for entry in rows(who, "executors") {
        let name = text(entry, "name");
        let when = match entry["when"].as_str() {
            Some(when) => format!("if: {when}"),
            // One default is enough, so the next is for when that cannot work.
            None if default => "otherwise".into(),
            None => {
                default = true;
                "default".into()
            }
        };
        let how = entry["how"].as_str().filter(|how| !how.is_empty());
        println!("  {when}\t{name}{}", how.map(|how| format!("\t{how}")).unwrap_or_default());
        if entry["missing"] == true {
            println!("    The role or group `{name}` is no longer available.");
        }
        for role in rows(entry, "roles") {
            let name = text(role, "name");
            match role["setup"].as_str() {
                Some(setup) => println!("    af new {name}\t{setup}"),
                None => println!("    The role `{name}` is no longer available."),
            }
        }
    }
    if rows(who, "executors").next().is_none() {
        println!("No executors are set.");
    } else if who["by_user"] == true {
        println!("The user chose these executors.");
    }
}

fn chat_id(text: &str) -> Result<u64, CliError> {
    parse_u64(text.trim_start_matches('#'), "chat ID in --chat")
}

fn number(args: &mut Vec<String>) -> Result<u64, CliError> {
    parse_u64(take_positional(args, "issue number")?.trim_start_matches('#'), "issue number")
}

/// Titles by status, in the order of the pipeline.
fn list(value: &Value, all: bool) {
    if value["turned_off"] == true {
        println!("Issues are turned off in this project. Use `af issue on` to turn them on.");
        return;
    }
    if value["enabled"] != true {
        println!("Issues were never used in this project. `af issue new \"TITLE\"` creates the first one and shows the tab to the user.");
        return;
    }
    let mut left = rows(value, "issues").collect::<Vec<_>>();
    if left.is_empty() {
        println!("No issues yet.");
    }
    let mut print = |name: &str, folded: bool| {
        let (here, others) = left.iter().partition::<Vec<&Value>, _>(|issue| issue["status"] == name);
        left = others;
        if here.is_empty() {
            return;
        }
        if folded && !all {
            println!("{name}\t{} hidden, --all shows them", here.len());
            return;
        }
        println!("{name}");
        for issue in here {
            let category = issue["category"].as_str().map(|category| format!("{category}\t"));
            let mark = value["board"]["mark"].as_str().filter(|_| issue["waiting"] == true);
            let mark = mark.map(|mark| format!("\t({mark})")).unwrap_or_default();
            let title = text(issue, "title");
            println!("  {}\t{}{title}{mark}", issue["id"], category.unwrap_or_default());
        }
    };
    for status in rows(&value["board"], "statuses") {
        print(&text(status, "name"), status["folded"] == true);
    }
    // Files that somebody wrote by hand can have any status.
    let mut other = rows(value, "issues").map(|issue| text(issue, "status")).collect::<Vec<_>>();
    other.dedup();
    other.iter().for_each(|name| print(name, false));
}

fn print_issue(value: &Value) {
    let issue = &value["issue"];
    let category = issue["category"].as_str().map(|category| format!("\t{category}"));
    let status = text(issue, "status");
    println!("{}\t{status}{}\t{}", issue["id"], category.unwrap_or_default(), text(issue, "title"));
    println!("{}", text(value, "folder"));
    if rows(&value["who"], "executors").next().is_some() {
        print_who(&value["who"]);
    } else {
        println!("Executors: not chosen");
    }
    let description = text(value, "text");
    if !description.is_empty() {
        println!("\n{description}");
    }
    let chat = |chat: &Value| {
        chat["chat"].as_u64().map_or("the user".to_owned(), |id| format!("#{id} {}", text(chat, "title")))
    };
    for reply in rows(value, "replies") {
        let author = chat(&reply["author"]);
        let work = reply["work"].is_object().then(|| format!(", work of {}", chat(&reply["work"])));
        if let (Some(from), Some(to)) = (reply["from"].as_str(), reply["to"].as_str()) {
            println!("\n-- {author}: {from} -> {to}{}", work.unwrap_or_default());
            continue;
        }
        if text(reply, "text").is_empty() {
            println!("\n-- {author} gave it to {}", chat(&reply["work"]));
            continue;
        }
        let commit = reply["commit"].as_str().map(|commit| format!(", commit {commit}"));
        println!("\n-- {author}{}{}", work.unwrap_or_default(), commit.unwrap_or_default());
        println!("{}", text(reply, "text"));
        for path in rows(reply, "files").filter_map(Value::as_str) {
            println!("File: {path}");
        }
    }
}
