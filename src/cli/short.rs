//! The short commands of `af`: one call and compact lines for what agents do
//! most. `akerflux` accepts them too.

use super::*;
use crate::limits::Limit;
use std::io::Read;

pub(super) const HELP: &str = "\
af, short Akerflux commands for agents

Subagents:
  af new CONNECTOR \"TITLE\" [--model M] [--effort E] [--worktree NAME] [BRIEF]
                          Create a subagent, check its setup and send the brief
  af models CONNECTOR [MODEL]
                          List model IDs, and effort IDs for a model
  af ls                   List your subagents
  af limits               Usage limits of the connectors your subagents use
  af send ID TEXT [--urgent|--replace]
                          Write to a subagent or another chat
  af edit ID ENTRY TEXT   Correct your message that still waits in a queue
  af read ID              Last reply of a subagent
  af read ID NUMBER       One message
  af read ID --list [--all]
                          Last 20 messages, or all with tool calls
  af wait ID... [--timeout SECONDS]
  af stop ID...|--all
  af rm ID...             Delete subagents

BRIEF and TEXT are one quoted argument, `-f FILE`, or `-` for standard input.
CONNECTOR is an ID, its unique beginning, a name, a project role, or an agent alias.

Shared aliases of the project (they stay until somebody removes them):
  af alias                List them
  af alias NAME           Show one
  af alias path NAME PATH
                          Every reader gets a short path, for file tools too
  af alias cmd NAME \"COMMAND\"
                          Share a command as text. Type it out to run it
  af alias agent NAME CONNECTOR [--model M] [--effort E]
                          A setup for `af new NAME \"TITLE\"`
      --for project       Who sees it: the whole project (default),
      --for children      your own subagents, or
      --for 12,14         these chats
  af alias rm NAME...     Remove your own aliases by name, or
  af alias rm --all       all of yours and those of deleted chats

Issues of the project:
  af issue [--category C] [--all]
                          List them by status. --all shows hidden ones
  af issue read NUMBER    The text of the user and the replies
  af issue new \"TITLE\" [--status S] [--category C] [TEXT]
                          Create one. The first one shows the Issues tab
  af issue move NUMBER [\"STATUS\"] [--category C] [--chat ID]
                          Keep the status current yourself. --chat gives the
                          issue to a subagent, which can then reply in it
  af issue reply NUMBER [--chat ID] [--commit HASH] [--ask] TEXT
                          ID is who did the work. --ask marks the issue as
                          waiting for the user until the next reply
  af issue board [-f FILE]
                          Statuses with rules, and categories. FILE is JSON:
                          {\"statuses\": [{\"name\": \"To do\", \"rule\": \"\"}], \"categories\": []}
  af issue on [--folder FOLDER]
  af issue off            Show or hide the tab. FOLDER is in the project
An issue in To do is not an order: take it when the user says so. Ask the user
before you change a board, switch or folder that they set by hand.
A subagent only reads issues and replies in the ones it was given.

Heavy commands, such as builds and test suites, take turns:
  af run COMMAND [ARGUMENT...]
                          Run it when it is its turn (`af run --help`)
  af run --bg COMMAND     The same in the background
  af bg COMMAND [ARGUMENT...]
                          Run any other long command in the background. Your
                          chat gets an update with the result
  af jobs                 Who runs and who waits for whom
  af jobs limit [N] [--threads N|all]
                          Commands at once and threads of each
  af jobs rm ID           Give up a place, or stop a background job

Roles, notes and worktrees for subagents: see `af skill show subagents`.

More:
  af skill show [subagents|NAME]
  af help all             Every command. They all work with `af`
Add --json to get one JSON value.
";

/// Runs the program under its `af` name.
pub fn run_af(args: Vec<OsString>) -> i32 {
    let first = args.first().and_then(|arg| arg.to_str());
    if args.len() <= 1 && matches!(first, None | Some("help" | "--help" | "-h")) {
        print!("{HELP}");
        return 0;
    }
    run(args)
}

pub(super) fn command(globals: &Globals, name: &str, args: &[String]) -> Result<i32, CliError> {
    let mut args = args.to_vec();
    match name {
        "new" => new(globals, args),
        "models" => models(globals, args),
        "ls" => {
            ensure_positional(&args, 0, "ls takes no arguments")?;
            let value = call(globals, "subagents.list", json!({}))?;
            show(globals, &value, |value| {
                rows(value, "threads").for_each(|thread| println!("{}", chat_line(thread)));
            });
            Ok(0)
        }
        "limits" => {
            ensure_positional(&args, 0, "limits takes no arguments")?;
            let value = call(globals, "subagents.limits", json!({}))?;
            print_value(globals, "subagents.limits", &value);
            Ok(0)
        }
        "send" => send(globals, args),
        "edit" => {
            let thread = parse_u64(&take_positional(&mut args, "chat ID")?, "chat ID")?;
            let entry = parse_u64(&take_positional(&mut args, "queue entry")?, "queue entry")?;
            let text = required_text(args)?;
            let params = json!({ "thread": thread, "entry": entry, "text": text });
            let value = call(globals, "subagents.edit", params)?;
            show(globals, &value, |_| println!("{thread}\tedited {entry}"));
            Ok(0)
        }
        "read" => read(globals, args),
        "wait" => command_subagents_wait(globals, &args),
        "stop" if take_switch(&mut args, "--all") => {
            ensure_positional(&args, 0, "stop --all takes no chat ID")?;
            let value = call(globals, "subagents.stop", json!({ "all": true }))?;
            show(globals, &value, |value| {
                println!("{} stopped", value["stopped"].as_u64().unwrap_or(0));
            });
            Ok(0)
        }
        "stop" => each(globals, &args, "subagents.stop", |value| text(value, "status")),
        "rm" => each(globals, &args, "subagents.delete", |value| match value["worktree"].as_str() {
            Some(name) => format!("deleted\tworktree {name} goes away once it is merged and clean"),
            None => "deleted".into(),
        }),
        "alias" => alias(globals, args),
        "jobs" => jobs::jobs(globals, args),
        other => Err(CliError::Usage(format!("unknown command {other}"))),
    }
}

pub(super) fn show(globals: &Globals, value: &Value, print: impl FnOnce(&Value)) {
    if globals.json {
        println!("{value}");
    } else {
        print(value);
        if let Some(reminder) = value.get("reminder").and_then(Value::as_str) {
            println!("{reminder}");
        }
    }
    let _ = std::io::stdout().flush();
}

pub(super) fn rows<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    value.get(key).and_then(Value::as_array).into_iter().flatten()
}

pub(super) fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("-").to_owned()
}

fn chat_line(thread: &Value) -> String {
    let agent = text(thread, "agent");
    let mut line = [
        thread["id"].to_string(),
        text(thread, "state"),
        agent.split(':').next().unwrap_or_default().to_owned(),
        text(thread, "model"),
        text(thread, "effort"),
        text(thread, "title"),
    ]
    .join("\t");
    if let Some(queued) = thread["queued"].as_u64().filter(|queued| *queued > 0) {
        line.push_str(&format!("\t{queued} queued"));
    }
    if thread["background_work"] == true {
        line.push_str("\tworks in the background");
    }
    line
}

/// One block for each connector. Lines hold only what the connector reported.
pub(super) fn print_limits(value: &Value) {
    if rows(value, "connectors").next().is_none() {
        println!("No subagents.");
    }
    for connector in rows(value, "connectors") {
        let children = rows(connector, "children").map(|id| format!("#{id}")).collect::<Vec<_>>();
        println!("{}\t{}\t{}", text(connector, "connector"), text(connector, "name"), children.join(" "));
        match connector["status"].as_str() {
            Some("reported") => {}
            Some("not_reported") => println!("  {}", text(connector, "message")),
            _ => println!("  failed: {}", text(connector, "message")),
        }
        for pool in rows(connector, "pools") {
            let name = pool["name"].as_str().or(pool["id"].as_str()).unwrap_or("-");
            if let Some(state) = pool["state"].as_str().filter(|state| *state != "available") {
                println!("  {name}\t{state}");
            }
            for limit in rows(pool, "limits") {
                println!("  {name}\t{}", limit_line(limit, chrono::Utc::now()));
            }
        }
    }
}

fn limit_line(limit: &Value, now: chrono::DateTime<chrono::Utc>) -> String {
    let limit = serde_json::from_value::<Limit>(limit.clone()).unwrap_or_default();
    let mut parts = limit.name.clone().into_iter().collect::<Vec<_>>();
    parts.extend(limit.amounts());
    parts.extend(limit.status.clone().filter(|status| status != "ok"));
    parts.extend(limit.resets_in(now));
    parts.join("\t")
}

/// Runs one operation for each chat and goes on after a failure.
fn each(
    globals: &Globals,
    args: &[String],
    operation: &str,
    done: impl Fn(&Value) -> String,
) -> Result<i32, CliError> {
    let threads = args
        .iter()
        .map(|id| parse_u64(id, "chat ID"))
        .collect::<Result<Vec<_>, _>>()?;
    if threads.is_empty() {
        return Err(CliError::Usage("missing chat ID".into()));
    }
    let mut client = open_client(globals)?;
    let (mut code, mut results) = (0, Vec::new());
    for id in threads {
        let outcome = client.call(operation, json!({ "thread": id })).map_err(CliError::from_rpc);
        match outcome {
            Ok(value) => {
                let status = done(&value);
                if !globals.json {
                    println!("{id}\t{status}");
                }
                results.push(json!({ "id": id, "status": status }));
            }
            Err(error) => {
                code = error.code();
                if !globals.json {
                    println!("{id}\tfailed: {}", error.message());
                }
                results.push(json!({
                    "id": id,
                    "error": { "code": error.machine(), "message": error.message() }
                }));
            }
        }
    }
    show(globals, &json!({ "results": results }), |_| {});
    Ok(code)
}

/// The text argument: quoted, from a file or from standard input.
pub(super) fn take_message(mut args: Vec<String>) -> Result<Option<String>, CliError> {
    let read = |text: std::io::Result<String>, from: &str| {
        text.map_err(|error| CliError::Usage(format!("{from}: {error}")))
    };
    let text = match args.first().map(String::as_str) {
        None => return Ok(None),
        Some("-f") => {
            args.remove(0);
            let path = take_positional(&mut args, "file after -f")?;
            read(std::fs::read_to_string(&path), &path)?
        }
        Some("-") => {
            args.remove(0);
            let mut text = String::new();
            read(
                std::io::stdin().read_to_string(&mut text).map(|_| text),
                "standard input",
            )?
        }
        Some(_) => args.remove(0),
    };
    ensure_positional(&args, 0, "Put the text in quotes, or use -f FILE or -.")?;
    if text.trim().is_empty() {
        return Err(CliError::Usage("the text is empty".into()));
    }
    Ok(Some(text))
}

fn required_text(args: Vec<String>) -> Result<String, CliError> {
    take_message(args)?.ok_or_else(|| CliError::Usage("missing text".into()))
}

fn send(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let thread = parse_u64(&take_positional(&mut args, "chat ID")?, "chat ID")?;
    let replace = take_last_switch(&mut args, "--replace");
    let urgent = take_last_switch(&mut args, "--urgent");
    let mut params = json!({ "thread": thread, "text": required_text(args)? });
    if replace {
        params["replace"] = json!(true);
    }
    let mut client = open_client(globals)?;
    // A chat without subagents of its own still writes to other chats.
    let own = client
        .call("subagents.list", json!({}))
        .is_ok_and(|value| rows(&value, "threads").any(|child| child["id"] == thread));
    if urgent {
        if !own {
            return Err(CliError::Usage("--urgent works for your own subagents only".into()));
        }
        params["urgent"] = json!(true);
    }
    let operation = if own { "subagents.send" } else { "threads.send" };
    let value = client.call(operation, params).map_err(CliError::from_rpc)?;
    show(globals, &value, |value| {
        let mut line = format!("{thread}\t{}", text(value, "status"));
        if let Some(entry) = value["queue_entry"].as_u64() {
            line.push_str(&format!("\tentry {entry}"));
        }
        if let Some(count) = value["replaced"].as_array().map(Vec::len) {
            line.push_str(&format!("\treplaced {count}"));
        }
        println!("{line}");
    });
    Ok(0)
}

fn read(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    const SHOWN: usize = 20;
    let all = take_switch(&mut args, "--all");
    let list = take_switch(&mut args, "--list") || all;
    let thread = parse_u64(&take_positional(&mut args, "chat ID")?, "chat ID")?;
    let number = args.first().map(|number| parse_u64(number, "message number")).transpose()?;
    ensure_positional(&args, 1, "read takes a chat ID and one message number")?;
    if list && number.is_some() {
        return Err(CliError::Usage("read takes a message number or --list".into()));
    }
    let mut client = open_client(globals)?;
    let mut request = |params| client.call("subagents.read", params).map_err(CliError::from_rpc);
    if list {
        let mut value = request(json!({ "thread": thread, "list": true }))?;
        if !all && let Some(messages) = value["messages"].as_array_mut() {
            messages.retain(|message| {
                !matches!(message["type"].as_str(), Some("tool" | "thinking" | "plan"))
            });
            messages.drain(..messages.len().saturating_sub(SHOWN));
        }
        print_value(globals, "subagents.read", &value);
        return Ok(0);
    }
    if let Some(number) = number {
        let value = request(json!({ "thread": thread, "message": number }))?;
        print_value(globals, "subagents.read", &value);
        return Ok(0);
    }
    let index = request(json!({ "thread": thread, "list": true, "type": "agent" }))?;
    let state = text(&index, "state");
    let Some(last) = rows(&index, "messages").last().and_then(|row| row["message"].as_u64()) else {
        show(globals, &index, |_| println!("{thread}\t{state}\tno reply yet"));
        return Ok(0);
    };
    let value = request(json!({ "thread": thread, "message": last }))?;
    show(globals, &value, |value| {
        println!("{thread}\t{state}\tmessage {last}");
        println!("{}", value.pointer("/message/text").and_then(Value::as_str).unwrap_or(""));
    });
    Ok(0)
}

/// What `af new` and `af models` ask of a connector.
struct Setup {
    connector: String,
    model: Option<String>,
    effort: Option<String>,
    /// The project role that this setup comes from.
    role: Option<String>,
    worktree: Option<String>,
}

/// Finds the connector for a short word. An exact connector always comes
/// before an alias, so an alias cannot stand in for a connector.
fn find_setup(client: &mut Client, word: &str) -> Result<Setup, CliError> {
    let listed = client.call("subagents.connectors", json!({})).map_err(CliError::from_rpc)?;
    let connectors = rows(&listed, "connectors").collect::<Vec<_>>();
    let is = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_lowercase();
    let wanted = word.to_lowercase();
    let find = |test: &dyn Fn(&Value) -> bool| {
        connectors.iter().copied().filter(|found| test(found)).collect::<Vec<_>>()
    };
    let named = |found: &Value| is(found, "template") == wanted || is(found, "name") == wanted;
    let mut found = find(&|found| is(found, "id") == wanted);
    if found.is_empty() {
        found = find(&named);
    }
    if found.is_empty()
        && let Ok(stored) = client.call("storage.list", json!({}))
        && let Some(role) = rows(&stored, "roles").find(|role| role["name"] == word)
    {
        // A role says `codex`, which is another ID on another machine.
        let wanted = text(role, "connector").to_lowercase();
        let named = |found: &Value| is(found, "template") == wanted || is(found, "name") == wanted;
        let mut found = find(&|found| is(found, "id") == wanted);
        if found.is_empty() {
            found = find(&named);
        }
        let [connector] = found.as_slice() else {
            return Err(rejected(format!(
                "The role `{word}` wants the connector `{wanted}`, which is not enabled here or not unique."
            )));
        };
        let value = |key: &str| role[key].as_str().map(str::to_owned);
        return Ok(Setup {
            connector: text(connector, "id"),
            model: value("model"),
            effort: value("effort"),
            role: Some(word.to_owned()),
            worktree: None,
        });
    }
    if found.is_empty()
        && let Ok(shared) = client.call("aliases.list", json!({}))
        && let Some(alias) = rows(&shared, "aliases")
            .find(|alias| alias["name"] == word && alias["kind"] == "agent")
    {
        let value = |key: &str| alias[key].as_str().map(str::to_owned);
        return Ok(Setup {
            connector: value("connector").unwrap_or_default(),
            model: value("model"),
            effort: value("effort"),
            role: None,
            worktree: None,
        });
    }
    if found.is_empty() {
        found = find(&|found| {
            is(found, "id").starts_with(&wanted) || is(found, "name").starts_with(&wanted)
        });
    }
    if let [connector] = found.as_slice() {
        return Ok(Setup {
            connector: text(connector, "id"),
            model: None,
            effort: None,
            role: None,
            worktree: None,
        });
    }
    let problem = if found.is_empty() { "No connector, role or agent alias" } else { "Several connectors" };
    let choices = if found.is_empty() { &connectors } else { &found };
    let choices = choices
        .iter()
        .map(|connector| format!("{} ({})", text(connector, "id"), text(connector, "name")))
        .collect::<Vec<_>>();
    Err(CliError::Usage(format!("{problem} for `{word}`. Choose from: {}", choices.join(", "))))
}

pub(super) fn rejected(message: String) -> CliError {
    CliError::Remote(RpcFailure {
        code: crate::api::error::codes::INVALID_STATE,
        message,
        machine: Some("invalid_state".into()),
        data: None,
    })
}

/// Creates a subagent and waits until its session took the model and effort.
/// A failed one is deleted, because it could not do anything.
fn create(client: &mut Client, title: &str, setup: &Setup) -> Result<Value, CliError> {
    const PATIENCE: Duration = Duration::from_secs(60);
    let mut params = json!({ "agent": setup.connector, "title": title });
    let options = [
        ("model", &setup.model),
        ("effort", &setup.effort),
        ("role", &setup.role),
        ("worktree", &setup.worktree),
    ];
    for (key, value) in options {
        if let Some(value) = value {
            params[key] = json!(value);
        }
    }
    let mut created = client.call("subagents.create", params).map_err(CliError::from_rpc)?;
    let id = created["thread"]["id"].clone();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let listed = client.call("subagents.list", json!({})).map_err(CliError::from_rpc)?;
        let thread = rows(&listed, "threads").find(|thread| thread["id"] == id).cloned();
        let Some(thread) = thread else {
            return Err(rejected(format!("Subagent #{id} is gone.")));
        };
        let state = text(&thread, "state");
        if matches!(state.as_str(), "failed" | "disconnected") {
            let reason = last_error(client, &id).unwrap_or(state);
            let left = client
                .call("subagents.delete", json!({ "thread": id }))
                .err()
                .map(|_| format!(" The unused subagent #{id} is still there."))
                .unwrap_or_default();
            return Err(rejected(format!("The subagent did not start: {reason}{left}")));
        }
        let ready = thread["session_id"].is_string();
        if ready || Instant::now() >= deadline {
            created["thread"] = thread;
            created["ready"] = json!(ready);
            return Ok(created);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn last_error(client: &mut Client, id: &Value) -> Option<String> {
    let index = client
        .call("subagents.read", json!({ "thread": id, "list": true, "type": "error" }))
        .ok()?;
    let number = rows(&index, "messages").last()?["message"].clone();
    let value = client.call("subagents.read", json!({ "thread": id, "message": number })).ok()?;
    value.pointer("/message/text")?.as_str().map(str::to_owned)
}

fn new(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let model = take_value(&mut args, "--model")?;
    let effort = take_value(&mut args, "--effort")?;
    let worktree = take_value(&mut args, "--worktree")?;
    let word = take_positional(&mut args, "connector")?;
    let title = take_positional(&mut args, "title")?;
    let brief = take_message(args)?;
    let mut client = open_client(globals)?;
    let mut setup = find_setup(&mut client, &word)?;
    // The effort of an alias belongs to its model.
    if model.is_some() {
        setup.effort = None;
    }
    setup.model = model.or(setup.model);
    setup.effort = effort.or(setup.effort);
    setup.worktree = worktree;
    let mut created = create(&mut client, &title, &setup)?;
    if let Some(brief) = brief {
        let id = created["thread"]["id"].clone();
        let sent = client
            .call("subagents.send", json!({ "thread": id, "text": brief }))
            .map_err(|failure| {
                rejected(format!("Subagent #{id} exists, but the brief was not sent: {}", failure.message))
            })?;
        created["thread"]["state"] = sent["status"].clone();
        created["status"] = sent["status"].clone();
    }
    show(globals, &created, |value| {
        println!("{}", chat_line(&value["thread"]));
        let worktree = &value["thread"]["worktree"];
        if let Some(name) = worktree["name"].as_str() {
            println!("worktree {name}\tbranch {name}\t{}", text(worktree, "folder"));
        }
        if value["ready"] == false {
            println!("The connector is still starting. You get an update if it fails.");
        }
    });
    Ok(0)
}

fn models(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let word = take_positional(&mut args, "connector")?;
    let model = (!args.is_empty()).then(|| args.remove(0));
    ensure_positional(&args, 0, "models takes a connector and one model")?;
    let mut client = open_client(globals)?;
    let mut setup = find_setup(&mut client, &word)?;
    setup.effort = None;
    setup.role = None;
    setup.model = model;
    // Only a session knows its models, so a short-lived subagent asks.
    let created = create(&mut client, "Model list", &setup)?;
    let id = created["thread"]["id"].clone();
    let read = client.call("subagents.read", json!({ "thread": id }));
    let deleted = client.call("subagents.delete", json!({ "thread": id }));
    let read = read.map_err(CliError::from_rpc)?;
    let options = read
        .pointer("/config/options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|option| matches!(option["category"].as_str(), Some("model" | "thought_level")))
        .map(|option| {
            json!({
                "option": if option["category"] == "model" { "model" } else { "effort" },
                "current": option["control"]["current"],
                "ids": rows(&option["control"], "choices").map(|choice| choice["value"].clone()).collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    show(globals, &json!({ "options": options }), |value| {
        for option in rows(value, "options") {
            let ids = rows(option, "ids").filter_map(Value::as_str).collect::<Vec<_>>();
            println!("{}\t{}", text(option, "option"), ids.join(" "));
        }
    });
    if let Err(failure) = deleted {
        eprintln!("Subagent #{id} could not be deleted: {}", failure.message);
    }
    Ok(0)
}

fn alias(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = super::project::project_params(globals);
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    match action.as_str() {
        "path" | "cmd" | "agent" => {
            let seen_by = take_value(&mut args, "--for")?;
            let model = take_value(&mut args, "--model")?;
            let effort = take_value(&mut args, "--effort")?;
            params["name"] = json!(take_positional(&mut args, "alias name")?);
            let value = take_positional(&mut args, "alias value")?;
            ensure_positional(&args, 0, "Put the value in quotes.")?;
            let mut client = open_client(globals)?;
            match action.as_str() {
                "path" => params["path"] = json!(current_directory_path().join(value)),
                "cmd" => params["command"] = json!(value),
                _ => {
                    let setup = find_setup(&mut client, &value)?;
                    params["connector"] = json!(setup.connector);
                }
            }
            for (key, value) in [("model", model), ("effort", effort)] {
                if let Some(value) = value {
                    params[key] = json!(value);
                }
            }
            match seen_by.as_deref() {
                None => {}
                Some(word @ ("project" | "children")) => params["visibility"] = json!(word),
                Some(ids) => {
                    let ids = ids
                        .split(',')
                        .map(|id| parse_u64(id.trim().trim_start_matches('#'), "chat ID in --for"))
                        .collect::<Result<Vec<_>, _>>()?;
                    params["visibility"] = json!("chats");
                    params["chats"] = json!(ids);
                }
            }
            let value = client.call("aliases.set", params).map_err(CliError::from_rpc)?;
            show(globals, &value, |value| println!("{}", alias_line(&value["alias"])));
            Ok(0)
        }
        "rm" if take_switch(&mut args, "--all") => {
            ensure_positional(&args, 0, "Pass names or --all, not both.")?;
            params["all"] = json!(true);
            let value = call(globals, "aliases.remove", params)?;
            show(globals, &value, |value| println!("{} removed", value["count"]));
            Ok(0)
        }
        "rm" => {
            if args.is_empty() {
                return Err(CliError::Usage("missing alias name".into()));
            }
            let mut client = open_client(globals)?;
            for name in args {
                params["name"] = json!(name);
                let value =
                    client.call("aliases.remove", params.clone()).map_err(CliError::from_rpc)?;
                show(globals, &value, |_| println!("{name}\tremoved"));
            }
            Ok(0)
        }
        action => {
            let name = match action {
                "list" => None,
                "show" => Some(take_positional(&mut args, "alias name")?),
                name => Some(name.to_owned()),
            };
            ensure_positional(&args, 0, "Use `af alias path|cmd|agent NAME VALUE` to add one.")?;
            let mut value = call(globals, "aliases.list", params)?;
            if let Some(name) = &name
                && let Some(aliases) = value["aliases"].as_array_mut()
            {
                aliases.retain(|alias| alias["name"] == name.as_str());
                if aliases.is_empty() {
                    return Err(rejected(format!("There is no alias `{name}`. `af alias` lists them.")));
                }
            }
            show(globals, &value, |value| {
                rows(value, "aliases").for_each(|alias| println!("{}", alias_line(alias)));
            });
            Ok(0)
        }
    }
}

fn alias_line(alias: &Value) -> String {
    let value = match (alias["kind"].as_str(), alias["link"].as_str()) {
        (Some("path"), Some(link)) => {
            let missing = if alias["missing"] == true { " (missing)" } else { "" };
            format!("{link} -> {}{missing}", text(alias, "value"))
        }
        // The `$` keeps `$(af alias NAME)` from running a command that the
        // permission checks of the agent have not seen.
        (Some("command"), _) => format!("$ {}", text(alias, "value")),
        _ => text(alias, "value"),
    };
    format!("{}\t{value}\t{}", text(alias, "name"), text(alias, "seen_by"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_line_shows_only_what_was_reported() {
        let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("date").to_utc();
        for (limit, line) in [
            (json!({"id": "a"}), ""),
            (
                json!({"id": "a", "name": "5-hour limit", "used_percent": 62.0, "status": "ok",
                       "resets_at": "2030-01-01T03:10:59+01:00"}),
                "5-hour limit\t62% used\tresets in 2h 10m",
            ),
            (
                json!({"id": "a", "used_percent": 40.5, "status": "warning", "resets_at": "2030-01-05T06:00:00Z"}),
                "40.5% used\twarning\tresets in 4d 6h",
            ),
            (json!({"id": "a", "remaining": 120.0, "unit": "credits"}), "120 credits left"),
            (
                json!({"id": "a", "used": 5.5, "limit": 20.0, "unit": "USD", "resets_at": "2029-12-31T00:00:00Z"}),
                "5.5 of 20 USD used\tresets in 0m",
            ),
            (json!({"id": "a", "resets_at": "soon"}), ""),
        ] {
            assert_eq!(limit_line(&limit, now), line);
        }
    }
}
