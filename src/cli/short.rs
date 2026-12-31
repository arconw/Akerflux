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
  af models refresh CONNECTOR[/PROVIDER]
                          Read a list again, only when the wanted model is not in it
  af ls                   List your subagents
  af limits               Usage limits of the connectors your subagents use
  af limits subscribe CONNECTOR PERCENT
                          Wake this chat when usage reaches PERCENT or resets
  af limits unsubscribe CONNECTOR
  af send ID TEXT [--after-turn|--urgent] [--replace]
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
CONNECTOR is an ID, its unique beginning, a name, or a project role.

Shared aliases of the project (they stay until somebody removes them):
  af alias                List them
  af alias NAME           Show one
  af alias --scripts-dir  Print the project’s helper script directory
  af alias save NAME [--replace TOKEN]
                          Save the host's latest alias suggestion
  af alias path NAME PATH
                          Every reader gets a short path, for file tools too
  af alias cmd NAME \"COMMAND\"
                          Share a command as text. Type it out to run it
      --for project       Who sees it: the whole project (default),
      --for children      your own subagents, or
      --for 12,14         these chats
  af alias rm NAME...     Remove your own aliases by name, or
  af alias rm --all       all of yours and those of deleted chats

Issues of the project:
  af issue [--category C] [--all]
                          List them by status. --all shows hidden ones
  af issue read NUMBER    The text of the user and the replies
  af issue subscribe      Wake this chat for issue changes by the user or other chats
  af issue unsubscribe    Stop these updates
  af issue new \"TITLE\" [--status S] [--category C] [--who NAME...] [TEXT]
                          Create one. The first one shows the Issues tab
  af issue move NUMBER [\"STATUS\"] [--category C] [--chat ID]
                          Keep the status current yourself. --chat gives the
                          issue to a subagent, which can then reply in it
  af issue reply NUMBER [--chat ID] [--commit HASH] [--ask] TEXT
                          ID is who did the work. --ask marks the issue as
                          waiting for an answer from the user
  af issue rename NUMBER \"NEW TITLE\"
  af issue delete NUMBER  Correct an untouched issue you created
  af issue who NUMBER|--category C [NAME | NAME=\"CONDITION\"]...
                          Roles and groups that work on it, or set them. The
                          first one without a condition is the default. An issue
                          without a list has that of its category
  af issue who NUMBER|--category C --clear
  af issue board [-f FILE]
                          Statuses with rules, and categories. FILE is JSON:
                          {\"statuses\": [{\"name\": \"To do\", \"rule\": \"\"}], \"categories\": []}
  af issue on [--folder FOLDER]
  af issue off            Show or hide the tab. FOLDER is in the project
Start an issue in To do when the user asks you to work on it.
A subagent only reads issues and replies in the ones it was given.

Main branch of the project:
  af main subscribe       Wake this chat when the local origin/main ref moves
  af main unsubscribe     Stop these updates
  af main push            Push the current HEAD to origin/main with attribution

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

Roles, groups, notes and worktrees for subagents: see `af skill show subagents`.

More:
  af skill show [PART|NAME]
                          The rules for all of this, in parts: jobs, issues,
                          subagents, updates, roles, worktrees, peers, cli, access.
                          Read a part before the first command it covers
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
        "models" => super::models::models(globals, args),
        "ls" => {
            ensure_positional(&args, 0, "ls takes no arguments")?;
            let value = call(globals, "subagents.list", json!({}))?;
            show(globals, &value, |value| {
                rows(value, "threads").for_each(|thread| println!("{}", chat_line(thread)));
            });
            Ok(0)
        }
        "limits" => limits(globals, args),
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

pub(super) fn chat_line(thread: &Value) -> String {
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

fn limits(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    if args.is_empty() {
        let value = call(globals, "subagents.limits", json!({}))?;
        print_value(globals, "subagents.limits", &value);
        return Ok(0);
    }
    let action = args.remove(0);
    if !matches!(action.as_str(), "subscribe" | "unsubscribe") {
        return Err(CliError::Usage("Use `af limits`, `af limits subscribe CONNECTOR PERCENT`, or `af limits unsubscribe CONNECTOR`.".into()));
    }
    let connector = take_positional(&mut args, "connector ID")?;
    let mut params = json!({ "connector": connector });
    if action == "subscribe" {
        params["threshold"] = json!(parse_u64(&take_positional(&mut args, "percentage used")?, "percentage used")?);
    }
    ensure_positional(&args, 0, "Pass a connector ID and, when subscribing, a percentage used.")?;
    let value = call(globals, &format!("limits.{action}"), params)?;
    show(globals, &value, |value| {
        let name = text(value, "name");
        if let Some(message) = value["message"].as_str() {
            println!("{message}");
        } else if value["subscribed"] == true {
            println!("Subscribed to {name} usage at {}% used", value["threshold"]);
        } else {
            println!("Unsubscribed from {name} usage");
        }
    });
    Ok(0)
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
    let mut switches = Vec::new();
    while let Some(switch) = ["replace", "urgent", "after_turn"]
        .into_iter()
        .find(|switch| take_last_switch(&mut args, &format!("--{}", switch.replace('_', "-"))))
    {
        switches.push(switch);
    }
    let urgent = switches.contains(&"urgent");
    let mut params = json!({ "thread": thread, "text": required_text(args)? });
    for switch in switches {
        params[switch] = json!(true);
    }
    let mut client = open_client(globals)?;
    // A chat without subagents of its own still writes to other chats.
    let own = client
        .call("subagents.list", json!({}))
        .is_ok_and(|value| rows(&value, "threads").any(|child| child["id"] == thread));
    if urgent && !own {
        return Err(CliError::Usage("--urgent works for your own subagents only".into()));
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
    let last = rows(&index, "messages")
        .filter(|row| row["background_job_acknowledgement"] != true)
        .last()
        .and_then(|row| row["message"].as_u64());
    let Some(last) = last else {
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

/// What `af new` asks of a connector.
pub(super) struct Setup {
    pub(super) connector: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    /// The project role that this setup comes from.
    pub(super) role: Option<String>,
    pub(super) worktree: Option<String>,
}

/// What the first word of `af new` names.
enum Found {
    Connector(String),
    Role(String),
}

/// Finds the connector for a short word. An exact connector always comes
/// before a role, so a role cannot stand in for a connector.
fn find_setup(globals: &Globals, client: &mut Client, word: &str) -> Result<Found, CliError> {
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
        && let Ok(stored) = client.call("storage.list", super::project::project_params(globals))
        && rows(&stored, "roles").any(|role| role["name"] == word)
    {
        return Ok(Found::Role(word.to_owned()));
    }
    if found.is_empty() {
        found = find(&|found| {
            is(found, "id").starts_with(&wanted) || is(found, "name").starts_with(&wanted)
        });
    }
    if let [connector] = found.as_slice() {
        return Ok(Found::Connector(text(connector, "id")));
    }
    let problem = if found.is_empty() { "No connector or role" } else { "Several connectors" };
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
pub(super) fn create(client: &mut Client, title: &str, setup: &Setup) -> Result<Value, CliError> {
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

pub(super) fn last_error(client: &mut Client, id: &Value) -> Option<String> {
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
    let group = take_value(&mut args, "--group")?;
    let word = take_positional(&mut args, "connector")?;
    let title = take_positional(&mut args, "title")?;
    let brief = take_message(args)?;
    let mut client = open_client(globals)?;
    let setup = match find_setup(globals, &mut client, &word)? {
        Found::Role(name) if model.is_none() && effort.is_none() => {
            return super::models::new_from_role(globals, &mut client, &name, group, &title, brief, worktree);
        }
        // A model or effort of its own turns the list of the role off.
        Found::Role(name) => {
            let first = super::models::first_setup(globals, &mut client, &name, group)?;
            // The effort of a role belongs to its model.
            let effort = if model.is_some() { effort } else { effort.or(first.effort) };
            Setup { model: model.or(first.model), effort, worktree, ..first }
        }
        Found::Connector(_) if group.is_some() => {
            return Err(CliError::Usage("--group goes with a role: af new ROLE \"TITLE\" --group G".into()));
        }
        Found::Connector(connector) => Setup { connector, model, effort, role: None, worktree },
    };
    start(globals, &mut client, &title, &setup, brief)
}

/// Creates one subagent with this setup and sends it the brief.
pub(super) fn start(
    globals: &Globals,
    client: &mut Client,
    title: &str,
    setup: &Setup,
    brief: Option<String>,
) -> Result<i32, CliError> {
    let mut created = create(client, title, setup)?;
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
    show(globals, &created, |value| print_created(value, None));
    Ok(0)
}

/// The lines for a new subagent, and how its model was chosen.
pub(super) fn print_created(value: &Value, how: Option<&str>) {
    println!("{}", chat_line(&value["thread"]));
    let worktree = &value["thread"]["worktree"];
    if let Some(name) = worktree["name"].as_str() {
        println!("worktree {name}\tbranch {name}\t{}", text(worktree, "folder"));
    }
    if value["ready"] == false {
        println!("The connector is still starting. You get an update if it fails.");
    }
    if let Some(how) = how {
        println!("{how}");
    }
}

fn alias(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    let mut params = super::project::project_params(globals);
    let action = if args.is_empty() { "list".into() } else { args.remove(0) };
    match action.as_str() {
        "--scripts-dir" => {
            ensure_positional(&args, 0, "Use `af alias --scripts-dir` without arguments.")?;
            params["scripts_dir"] = json!(true);
            let result = call(globals, "aliases.list", params)?;
            if result["scripts_dir"].is_null() {
                return Err(rejected("The project helper script directory is unavailable.".into()));
            }
            show(globals, &result, |value| println!("{}", text(value, "scripts_dir")));
            Ok(0)
        }
        "agent" => {
            take_value(&mut args, "--for")?;
            Err(CliError::Usage(format!(
                "Agent aliases are roles now: af role set {}",
                if args.is_empty() { "NAME CONNECTOR".into() } else { args.join(" ") }
            )))
        }
        "save" if !args.is_empty() => {
            if let Some(token) = take_value(&mut args, "--replace")? {
                params["confirm"] = json!(token);
            }
            params["name"] = json!(take_positional(&mut args, "alias name")?);
            params["suggested"] = json!(true);
            ensure_positional(&args, 0, "Pass a name for the suggested alias.")?;
            let result = call(globals, "aliases.set", params)?;
            show(globals, &result, print_alias_save);
            Ok(if result["status"] == "confirm_replace" { 5 } else { 0 })
        }
        "path" | "cmd" => {
            let seen_by = take_value(&mut args, "--for")?;
            params["name"] = json!(take_positional(&mut args, "alias name")?);
            let value = take_positional(&mut args, "alias value")?;
            ensure_positional(&args, 0, "Put the value in quotes.")?;
            if action == "path" {
                params["path"] = json!(current_directory_path().join(value));
            } else {
                params["command"] = json!(value);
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
            let value = call(globals, "aliases.set", params)?;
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
            ensure_positional(&args, 0, "Use `af alias path|cmd NAME VALUE` to add one.")?;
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

fn print_alias_save(result: &Value) {
    let alias = &result["alias"];
    let name = text(alias, "name");
    match result["status"].as_str() {
        Some("confirm_replace") => {
            let owner = alias["owner"].as_u64().map_or_else(
                || "the user".into(), |id| format!("chat #{id}")
            );
            let kind = text(alias, "kind");
            let body = text(alias, "value");
            let prefix = if kind == "command" { "$ " } else { "" };
            println!("Alias {name} belongs to {owner}. Its current {kind} is
{prefix}{body}");
            if let Some(token) = result["confirm"].as_str() {
                println!("Replace it with the suggestion? Run `af alias save {name} --replace {token}`.");
            } else {
                println!("Choose another name for the suggestion.");
            }
        }
        Some("reused") => println!("The same value is already saved as `{name}`. {}", alias_line(alias)),
        Some("replaced") => println!("Alias {name} replaced. {}", alias_line(alias)),
        _ => println!("Alias {name} saved. {}", alias_line(alias)),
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
