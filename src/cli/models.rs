//! `af models`: the model catalog, the models of a role, and the fallback of
//! `af new ROLE` along a role's models in priority order.

use super::short::{Setup, create, last_error, print_created, rejected, rows, show, start, text};
use super::*;
use crate::limits::span;
use chrono::{DateTime, Utc};

/// More models than this are listed by provider first.
const LONG_LIST: usize = 40;
/// How long the first reading of a connector may take.
const FIRST_READING: Duration = Duration::from_secs(90);
/// How long `af models refresh` follows the refresh.
const REFRESH_PATIENCE: Duration = Duration::from_secs(180);
/// How long `af new ROLE` watches the first turn before the next model could
/// take over.
const FIRST_TURN: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(400);

pub(super) const NO_MODELS: &str = "Ask the user in one line to fill in which models the roles and groups should use. \
    Include [Set up roles](akerflux-settings:roles). \
    Do not choose or save models yourself. Continue after the user fills them in.";

/// What `af models` says while a server from before the catalog still runs.
const OLD_SERVER: &str = "The server still runs an older Akerflux without the model catalog. It has to be \
    restarted to use this build, when nothing is working there: Settings → Servers → Update when idle. \
    An agent tells the user and does not restart it.";

/// Whether the server runs an older build that does not know the operation.
fn older_server(failure: &RpcFailure) -> bool {
    failure.code == crate::api::error::codes::METHOD_NOT_FOUND
}

/// A call of the model catalog, which an older server does not have.
fn catalog_call(client: &mut Client, operation: &str, params: Value) -> Result<Value, CliError> {
    client.call(operation, params).map_err(|failure| {
        if older_server(&failure) { rejected(OLD_SERVER.into()) } else { CliError::from_rpc(failure) }
    })
}

fn ago(at: &Value, now: DateTime<Utc>) -> Option<String> {
    let at = DateTime::parse_from_rfc3339(at.as_str()?).ok()?.to_utc();
    let minutes = (now - at).num_minutes();
    Some(if minutes < 1 { "just now".into() } else { format!("{} ago", span(minutes)) })
}

/// The short name of a connector in these listings: its template when only
/// one connector has it.
fn label(listing: &Value, all: &[Value]) -> String {
    let template = text(listing, "template");
    let shared = all.iter().filter(|other| other["template"] == listing["template"]).count() > 1;
    if shared { text(listing, "connector") } else { template }
}

fn count(listing: &Value) -> String {
    let models = rows(listing, "models").count();
    let mut providers = rows(listing, "models").filter_map(|model| model["provider"].as_str()).collect::<Vec<_>>();
    providers.sort_unstable();
    providers.dedup();
    let noun = if models == 1 { "model" } else { "models" };
    match providers.len() {
        0 => format!("{models} {noun}"),
        1 => format!("{models} {noun}, 1 provider"),
        many => format!("{models} {noun}, {many} providers"),
    }
}

fn state(listing: &Value, now: DateTime<Utc>) -> String {
    let read = ago(&listing["read_at"], now);
    let list = read.as_ref().map(|read| format!("list from {read}")).unwrap_or_default();
    match listing["state"].as_str() {
        Some("refreshing") if read.is_some() => format!("refreshing, {list}"),
        Some("refreshing") => "reading for the first time".into(),
        Some("failed") => {
            let failure = &listing["failure"];
            let when = ago(&failure["at"], now).unwrap_or_default();
            let message = text(failure, "message");
            match read {
                Some(_) => format!("refresh failed {when}: {message} {}", capitalized(&list)),
                None => format!("failed {when}: {message}"),
            }
        }
        Some("unread") => "not read yet".into(),
        _ => read.map_or_else(|| "not read yet".into(), |read| format!("updated {read}")),
    }
}

fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}

fn summary(listing: &Value, all: &[Value], now: DateTime<Utc>) -> String {
    format!("{}\t{}\t{}\t{}", label(listing, all), text(listing, "name"), count(listing), state(listing, now))
}

/// `ID  Name  effort low high*  speed off* fast`, `*` for what a new session
/// takes.
fn model_line(model: &Value) -> String {
    let choices = |choices: &Value, current: &Value| {
        choices
            .as_array()
            .into_iter()
            .flatten()
            .map(|choice| {
                let id = text(choice, "id");
                if current.as_str() == Some(id.as_str()) { format!("{id}*") } else { id }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let name = match model["provider_name"].as_str() {
        Some(provider) => format!("{provider} / {}", text(model, "name")),
        None => text(model, "name"),
    };
    let mut parts = vec![text(model, "id"), name];
    if model["efforts"].is_array() {
        parts.push(format!("effort {}", choices(&model["efforts"], &model["default_effort"])));
    }
    for option in rows(model, "options") {
        parts.push(format!("{} {}", text(option, "id"), choices(&option["choices"], &option["current"])));
    }
    parts.join("\t")
}

fn list_call(client: &mut Client, params: Value) -> Result<Vec<Value>, CliError> {
    let value = catalog_call(client, "models.list", params)?;
    Ok(rows(&value, "connectors").cloned().collect())
}

/// What a word names: a connector of the listing, a role or group, or a
/// connector by the beginning of its ID or name. Like `af new`, an exact
/// connector comes before a role, and a role before a beginning.
enum Named {
    Connector(String),
    Setup(String),
}

fn name_word(globals: &Globals, client: &mut Client, all: &[Value], word: &str) -> Result<Named, CliError> {
    let wanted = word.to_lowercase();
    let is = |listing: &Value, key: &str| listing[key].as_str().unwrap_or_default().to_lowercase();
    let exact = all.iter().filter(|listing| {
        is(listing, "connector") == wanted || is(listing, "template") == wanted || is(listing, "name") == wanted
    });
    if let [listing] = exact.collect::<Vec<_>>().as_slice() {
        return Ok(Named::Connector(text(listing, "connector")));
    }
    if let Ok(stored) = client.call("storage.list", super::project::project_params(globals))
        && (rows(&stored, "roles").any(|role| role["name"] == word)
            || rows(&stored, "groups").any(|group| group["name"] == word))
    {
        return Ok(Named::Setup(word.to_owned()));
    }
    // The server finds a connector by the beginning of its ID or name.
    Ok(Named::Connector(word.to_owned()))
}

pub(super) fn models(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    if args.first().map(String::as_str) == Some("refresh") {
        args.remove(0);
        return refresh(globals, args);
    }
    let mut client = open_client(globals)?;
    let now = Utc::now();
    let all = list_call(&mut client, json!({}))?;
    let Some(word) = (!args.is_empty()).then(|| args.remove(0)) else {
        let all = wait_for_first(&mut client, json!({}), all)?;
        show(globals, &json!({ "connectors": all }), |_| {
            for listing in &all {
                println!("{}", summary(listing, &all, now));
            }
        });
        return Ok(0);
    };
    let narrow = (!args.is_empty()).then(|| args.remove(0));
    ensure_positional(&args, 0, "models takes a connector or role and one model or search word")?;
    let (word, provider) = match word.split_once('/') {
        Some((word, provider)) => (word.to_owned(), Some(provider.to_owned())),
        None => (word, None),
    };
    let connector = match name_word(globals, &mut client, &all, &word)? {
        Named::Setup(name) if provider.is_none() => return role_models(globals, &mut client, &name, narrow),
        Named::Setup(name) => return Err(CliError::Usage(format!("`{name}` is a role or group, not a connector."))),
        Named::Connector(connector) => connector,
    };
    let mut params = json!({ "connector": connector });
    let listed = list_call(&mut client, params.clone())?;
    let listed = wait_for_first(&mut client, params.clone(), listed)?;
    let [listing] = listed.as_slice() else {
        return Err(rejected(format!("No connector `{word}`.")));
    };
    if let Some(provider) = &provider {
        params["provider"] = json!(provider);
    }
    if let Some(narrow) = &narrow {
        let exact = rows(listing, "models").any(|model| model["id"] == narrow.as_str());
        params[if exact { "model" } else { "search" }] = json!(narrow);
    }
    let listed = list_call(&mut client, params.clone())?;
    let shown = listed.first().cloned().unwrap_or_else(|| listing.clone());
    let filtered = provider.is_some() || narrow.is_some();
    show(globals, &json!({ "connectors": [shown.clone()] }), |_| {
        println!("{}", summary(listing, &all, now));
        let models = rows(&shown, "models").collect::<Vec<_>>();
        let providers = provider_counts(&shown);
        if !filtered && models.len() > LONG_LIST && !providers.is_empty() {
            for (id, name, count) in &providers {
                let name = if name == id { String::new() } else { format!("{name}\t") };
                println!("{id}\t{name}{count} models");
            }
            println!(
                "Too many to list. Narrow it down: af models {}/PROVIDER or af models {} WORD",
                label(listing, &all),
                label(listing, &all)
            );
            return;
        }
        if models.is_empty() && filtered {
            let wanted = provider.as_ref().map_or_else(|| label(listing, &all), |provider| format!("{}/{provider}", label(listing, &all)));
            println!("No model matches. If it should be there: af models refresh {wanted}");
        }
        for model in models {
            println!("{}", model_line(model));
        }
    });
    Ok(0)
}

fn provider_counts(listing: &Value) -> Vec<(String, String, usize)> {
    let mut providers: Vec<(String, String, usize)> = Vec::new();
    for model in rows(listing, "models") {
        let Some(id) = model["provider"].as_str() else { continue };
        match providers.iter_mut().find(|(known, ..)| known == id) {
            Some((_, _, count)) => *count += 1,
            None => {
                let name = model["provider_name"].as_str().unwrap_or(id);
                providers.push((id.to_owned(), name.to_owned(), 1));
            }
        }
    }
    providers
}

/// Waits while a connector without any list yet is read for the first time.
fn wait_for_first(client: &mut Client, params: Value, mut listed: Vec<Value>) -> Result<Vec<Value>, CliError> {
    let first = |listed: &[Value]| {
        listed.iter().any(|listing| listing["refreshing"] == true && listing["read_at"].is_null())
    };
    if !first(&listed) {
        return Ok(listed);
    }
    eprintln!("Reading the models for the first time…");
    let deadline = Instant::now() + FIRST_READING;
    while first(&listed) && Instant::now() < deadline {
        std::thread::sleep(POLL);
        listed = list_call(client, params.clone())?;
    }
    Ok(listed)
}

/// `af models refresh [CONNECTOR[/PROVIDER]]`. A connector is read as a
/// whole, so a provider is read with it and only reported alone.
fn refresh(globals: &Globals, args: Vec<String>) -> Result<i32, CliError> {
    ensure_positional(&args, 1, "models refresh takes one connector or CONNECTOR/PROVIDER at most")?;
    let (connector, provider) = match args.first().map(|word| word.split_once('/')) {
        None => (None, None),
        Some(None) => (args.first().cloned(), None),
        Some(Some((_, ""))) => return Err(CliError::Usage("Name a provider after `/`, or leave out the `/`.".into())),
        Some(Some((connector, provider))) => (Some(connector.to_owned()), Some(provider.to_owned())),
    };
    let mut params = json!({});
    if let Some(connector) = &connector {
        params["connector"] = json!(connector);
    }
    let mut client = open_client(globals)?;
    let all = list_call(&mut client, json!({}))?;
    let started = catalog_call(&mut client, "models.refresh", params.clone())?;
    let ids = rows(&started, "connectors").map(|row| text(row, "connector")).collect::<Vec<_>>();
    let shown = |listing: &Value| match &provider {
        Some(provider) => format!("{}/{provider}", label(listing, &all)),
        None => label(listing, &all),
    };
    if !globals.json {
        for row in rows(&started, "connectors") {
            let listing = all.iter().find(|listing| listing["connector"] == row["connector"]).unwrap_or(row);
            println!("{}\trefreshing", shown(listing));
        }
    }
    let mut narrowed = params.clone();
    if let Some(provider) = &provider {
        narrowed["provider"] = json!(provider);
    }
    let mut pending = ids.clone();
    let deadline = Instant::now() + REFRESH_PATIENCE;
    let mut listed = Vec::new();
    while !pending.is_empty() && Instant::now() < deadline {
        std::thread::sleep(POLL);
        listed = list_call(&mut client, narrowed.clone())?;
        let now = Utc::now();
        for listing in &listed {
            let id = text(listing, "connector");
            if listing["refreshing"] != true && pending.contains(&id) {
                pending.retain(|known| *known != id);
                if !globals.json {
                    println!("{}\t{}\t{}", shown(listing), count(listing), state(listing, now));
                }
            }
        }
    }
    if !globals.json {
        for id in &pending {
            println!("{id}\tstill refreshing. `af models` shows it when it is done.");
        }
    }
    if let (Some(provider), [listing]) = (&provider, listed.as_slice())
        && listing["refreshing"] != true
        && listing["state"] != "failed"
        && rows(listing, "models").next().is_none()
    {
        let whole = list_call(&mut client, params.clone())?;
        let providers = whole.first().map(provider_counts).unwrap_or_default();
        let names = providers.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>();
        let choices = if names.is_empty() { "It has no providers.".to_owned() } else { format!("Providers: {}.", names.join(", ")) };
        return Err(rejected(format!("{} has no provider `{provider}`. {choices}", text(listing, "name"))));
    }
    let summaries = listed
        .iter()
        .map(|listing| {
            json!({
                "connector": listing["connector"],
                "name": listing["name"],
                "provider": provider,
                "state": listing["state"],
                "models": rows(listing, "models").count(),
                "read_at": listing["read_at"],
                "failure": listing["failure"],
            })
        })
        .collect::<Vec<_>>();
    if globals.json {
        println!("{}", json!({ "connectors": summaries }));
    }
    Ok(0)
}

fn setup_line(row: &Value) -> String {
    let setup = crate::project_storage::ModelSetup {
        connector: text(row, "connector"),
        model: row["model"].as_str().map(ToOwned::to_owned),
        effort: row["effort"].as_str().map(ToOwned::to_owned),
    };
    setup.line()
}

/// Where the models came from, for the reports.
fn source(value: &Value, name: &str) -> String {
    match (value["kind"].as_str(), value["group"].as_str()) {
        (Some("group"), _) => format!("the group {name}"),
        (_, Some(group)) => format!("the group {group}"),
        _ => format!("the role {name}"),
    }
}

fn no_models(name: &str) -> CliError {
    rejected(format!("The role {name} has no models, and no group gives it any. {NO_MODELS}"))
}

fn role_models(globals: &Globals, client: &mut Client, name: &str, group: Option<String>) -> Result<i32, CliError> {
    let mut params = setups_params(name, group);
    params["all"] = json!(true);
    let value = catalog_call(client, "subagents.setups", params)?;
    let setups = rows(&value, "setups").collect::<Vec<_>>();
    if setups.is_empty() {
        return Err(no_models(name));
    }
    show(globals, &value, |value| {
        let kind = text(value, "kind");
        let from = match value["group"].as_str() {
            Some(group) if kind == "role" => format!("\tmodels of the group {group}"),
            _ => String::new(),
        };
        let noun = if setups.len() == 1 { "model" } else { "models" };
        println!("{name}\t{kind}\t{} {noun}{from}", setups.len());
        for row in &setups {
            let status = match row["status"].as_str() {
                Some("skipped") => text(row, "reason"),
                Some("available") => "available".into(),
                _ => row["note"].as_str().unwrap_or("not checked").to_owned(),
            };
            println!("{}\t{}\t{status}", row["index"].as_u64().unwrap_or(0) + 1, setup_line(row));
        }
    });
    Ok(0)
}

fn setups_params(name: &str, group: Option<String>) -> Value {
    let mut params = json!({ "role": name });
    if let Some(group) = group {
        params["group"] = json!(group);
    }
    params
}

/// The one connector, model and effort of a role on a server from before
/// model lists, found as `af new` found it then.
fn old_role(stored: &Value, connectors: &Value, name: &str) -> Result<Setup, CliError> {
    let Some(role) = rows(stored, "roles").find(|role| role["name"] == name) else {
        return Err(rejected(format!("No role `{name}`.")));
    };
    let is = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_lowercase();
    // A role says `codex`, which is another ID on another machine.
    let wanted = is(role, "connector");
    let find = |test: &dyn Fn(&Value) -> bool| rows(connectors, "connectors").filter(|found| test(found)).collect::<Vec<_>>();
    let mut found = find(&|found| is(found, "id") == wanted);
    if found.is_empty() {
        found = find(&|found| is(found, "template") == wanted || is(found, "name") == wanted);
    }
    let [connector] = found.as_slice() else {
        return Err(rejected(format!(
            "The role `{name}` wants the connector `{wanted}`, which is not enabled here or not unique."
        )));
    };
    let value = |key: &str| role[key].as_str().map(ToOwned::to_owned);
    Ok(Setup {
        connector: text(connector, "id"),
        model: value("model"),
        effort: value("effort"),
        role: Some(name.to_owned()),
        worktree: None,
    })
}

fn old_role_setup(globals: &Globals, client: &mut Client, name: &str) -> Result<Setup, CliError> {
    let stored = client.call("storage.list", super::project::project_params(globals)).map_err(CliError::from_rpc)?;
    let connectors = client.call("subagents.connectors", json!({})).map_err(CliError::from_rpc)?;
    old_role(&stored, &connectors, name)
}

/// The models of a role in priority order, or `None` from a server that
/// predates them.
fn role_setups(client: &mut Client, params: Value) -> Result<Option<Value>, CliError> {
    match client.call("subagents.setups", params) {
        Err(failure) if older_server(&failure) => Ok(None),
        value => value.map(Some).map_err(CliError::from_rpc),
    }
}

/// The first model of a role, for `af new ROLE --model M`, which uses its
/// connector without the list.
pub(super) fn first_setup(
    globals: &Globals,
    client: &mut Client,
    name: &str,
    group: Option<String>,
) -> Result<Setup, CliError> {
    let Some(value) = role_setups(client, setups_params(name, group))? else {
        return old_role_setup(globals, client, name);
    };
    let Some(first) = rows(&value, "setups").next() else {
        return Err(no_models(name));
    };
    let Some(connector) = first["agent"].as_str() else {
        return Err(rejected(format!(
            "The first model of {} wants the connector `{}`: {}.",
            source(&value, name),
            text(first, "connector"),
            text(first, "reason")
        )));
    };
    Ok(Setup {
        connector: connector.to_owned(),
        model: first["model"].as_str().map(ToOwned::to_owned),
        effort: first["effort"].as_str().map(ToOwned::to_owned),
        role: Some(name.to_owned()),
        worktree: None,
    })
}

/// What the first turn of a new subagent showed.
enum FirstTurn {
    Working,
    Failed(String),
}

/// A short first answer that says that a limit is reached, as some adapters
/// report it instead of an error.
fn says_limit(text: &str) -> bool {
    const SIGNS: [&str; 11] = [
        "usage limit", "rate limit", "limit reached", "limit exceeded", "quota exceeded", "exceeded your",
        "resource_exhausted", "out of credits", "insufficient credits", "insufficient_quota", "too many requests",
    ];
    let text = text.to_lowercase();
    text.chars().count() < 600 && SIGNS.iter().any(|sign| text.contains(sign))
}

/// Watches the first turn until the agent shows work or the turn fails, so
/// that a limit that the start did not reveal still lets the next model try.
fn watch_first_turn(client: &mut Client, id: &Value) -> FirstTurn {
    let deadline = Instant::now() + FIRST_TURN;
    while Instant::now() < deadline {
        std::thread::sleep(POLL);
        let Ok(index) = client.call("subagents.read", json!({ "thread": id, "list": true })) else {
            return FirstTurn::Working;
        };
        let state = text(&index, "state");
        if matches!(state.as_str(), "failed" | "disconnected") {
            return FirstTurn::Failed(last_error(client, id).unwrap_or(state));
        }
        let messages = rows(&index, "messages").collect::<Vec<_>>();
        if messages.iter().any(|row| matches!(row["type"].as_str(), Some("thinking" | "tool" | "plan"))) {
            return FirstTurn::Working;
        }
        let ended = !matches!(state.as_str(), "running" | "cancelling");
        if let Some(number) = messages.iter().rev().find(|row| row["type"] == "agent").map(|row| row["message"].clone()) {
            let said = client
                .call("subagents.read", json!({ "thread": id, "message": number }))
                .ok()
                .and_then(|value| value.pointer("/message/text").and_then(Value::as_str).map(ToOwned::to_owned))
                .unwrap_or_default();
            if !says_limit(&said) {
                return FirstTurn::Working;
            }
            if ended {
                return FirstTurn::Failed(said.lines().next().unwrap_or_default().to_owned());
            }
        } else if ended {
            return FirstTurn::Working;
        }
    }
    FirstTurn::Working
}

/// Starts a subagent of a role with the first of its models that is
/// available, and goes down the list when a start or a first answer fails.
pub(super) fn new_from_role(
    globals: &Globals,
    client: &mut Client,
    name: &str,
    group: Option<String>,
    title: &str,
    brief: Option<String>,
    worktree: Option<String>,
) -> Result<i32, CliError> {
    let mut params = setups_params(name, group);
    let Some(mut value) = role_setups(client, params.clone())? else {
        // A server from before model lists starts the role as it did then.
        let setup = Setup { worktree, ..old_role_setup(globals, client, name)? };
        return start(globals, client, title, &setup, brief);
    };
    let mut setups = rows(&value, "setups").cloned().collect::<Vec<_>>();
    if setups.is_empty() {
        return Err(no_models(name));
    }
    let source = source(&value, name);
    let mut skipped = Vec::new();
    let (mut index, mut checked) = (0, None);
    while index < setups.len() {
        let row = setups[index].clone();
        let entry = format!("{}, {}", index + 1, setup_line(&row));
        match row["status"].as_str() {
            Some("skipped") => {
                skipped.push(format!("{entry}: {}", text(&row, "reason")));
                index += 1;
                continue;
            }
            Some("unchecked") if index > 0 && checked != Some(index) => {
                // Limits are read on the way down the list only.
                params["from"] = json!(index);
                value = client.call("subagents.setups", params.clone()).map_err(CliError::from_rpc)?;
                setups = rows(&value, "setups").cloned().collect();
                checked = Some(index);
                continue;
            }
            _ => {}
        }
        let later = setups.iter().skip(index + 1).any(|row| row["status"] != "skipped");
        let setup = Setup {
            connector: row["agent"].as_str().map_or_else(|| text(&row, "connector"), ToOwned::to_owned),
            model: row["model"].as_str().map(ToOwned::to_owned),
            effort: row["effort"].as_str().map(ToOwned::to_owned),
            role: Some(name.to_owned()),
            worktree: worktree.clone(),
        };
        let mut created = match create(client, title, &setup) {
            Ok(created) => created,
            // The caller has to read first: no other model would start either.
            Err(CliError::Remote(failure))
                if failure.data.as_deref().is_some_and(|data| !data[crate::skill_parts::DETAIL].is_null()) =>
            {
                return Err(CliError::Remote(failure));
            }
            Err(failure) => {
                skipped.push(format!("{entry}: {}", failure.message()));
                index += 1;
                continue;
            }
        };
        let id = created["thread"]["id"].clone();
        if let Some(brief) = &brief {
            let sent = client
                .call("subagents.send", json!({ "thread": id, "text": brief }))
                .map_err(|failure| rejected(format!("Subagent #{id} exists, but the brief was not sent: {}", failure.message)))?;
            created["thread"]["state"] = sent["status"].clone();
            created["status"] = sent["status"].clone();
            if later && let FirstTurn::Failed(reason) = watch_first_turn(client, &id) {
                let _ = client.call("subagents.delete", json!({ "thread": id }));
                skipped.push(format!("{entry}: {reason}"));
                index += 1;
                continue;
            }
        }
        let took = format!("Took model {} of {source}.", index + 1);
        let skips = if skipped.is_empty() { String::new() } else { format!(" Skipped {}.", skipped.join("; ")) };
        created["setup"] = json!({ "index": index, "source": source, "skipped": skipped });
        show(globals, &created, |value| print_created(value, Some(&format!("{took}{skips}"))));
        return Ok(0);
    }
    Err(rejected(format!("No model of {source} could start: {}.", skipped.join("; "))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_from_before_model_lists_gets_the_role_and_a_restart_note() {
        let stored = json!({ "roles": [{ "name": "reviewer", "connector": "codex", "model": "gpt-5", "effort": "high", "rules": "" }] });
        let connectors = json!({ "connectors": [
            { "id": "codex:51a0d63efd70d4a1", "template": "codex", "name": "Codex work" },
            { "id": "opencode", "template": "opencode", "name": "OpenCode" }
        ] });
        let Ok(setup) = old_role(&stored, &connectors, "reviewer") else { panic!("the role's connector") };
        assert_eq!(setup.connector, "codex:51a0d63efd70d4a1", "a role names a template");
        assert_eq!((setup.model.as_deref(), setup.effort.as_deref()), (Some("gpt-5"), Some("high")));
        assert_eq!(setup.role.as_deref(), Some("reviewer"));
        let none = json!({ "connectors": [{ "id": "opencode", "template": "opencode", "name": "OpenCode" }] });
        let Err(CliError::Remote(failure)) = old_role(&stored, &none, "reviewer") else { panic!() };
        assert!(failure.message.contains("wants the connector `codex`"), "{}", failure.message);

        let unknown = RpcFailure {
            code: crate::api::error::codes::METHOD_NOT_FOUND,
            message: "unknown application operation".into(),
            machine: Some("method_not_found".into()),
            data: None,
        };
        assert!(older_server(&unknown));
        assert!(!older_server(&RpcFailure { code: crate::api::error::codes::NOT_FOUND, ..unknown }));
    }

    #[test]
    fn listing_lines_say_how_old_the_list_is() {
        let now = DateTime::parse_from_rfc3339("2030-01-01T12:00:00Z").expect("date").to_utc();
        let listing = |state: &str, failure: Value| {
            json!({
                "connector": "opencode", "template": "opencode", "name": "Opencode", "state": state,
                "refreshing": state == "refreshing", "read_at": "2030-01-01T10:55:00Z", "failure": failure,
                "models": [{"id": "a/x", "provider": "a"}, {"id": "b/y", "provider": "b"}]
            })
        };
        let ready = listing("ready", Value::Null);
        assert_eq!(summary(&ready, std::slice::from_ref(&ready), now), "opencode\tOpencode\t2 models, 2 providers\tupdated 1h 5m ago");
        assert_eq!(state(&listing("refreshing", Value::Null), now), "refreshing, list from 1h 5m ago");
        let failed = listing("failed", json!({"message": "Sign-in required.", "at": "2030-01-01T11:57:00Z"}));
        assert_eq!(state(&failed, now), "refresh failed 3m ago: Sign-in required. List from 1h 5m ago");
    }

    #[test]
    fn a_model_line_marks_the_defaults() {
        let model = json!({
            "id": "gpt-6.2-sol", "name": "6.2 Sol",
            "efforts": [{"id": "low"}, {"id": "high"}], "default_effort": "high",
            "options": [{"id": "speed", "current": "off", "choices": [{"id": "off"}, {"id": "fast"}]}]
        });
        assert_eq!(model_line(&model), "gpt-6.2-sol\t6.2 Sol\teffort low high*\tspeed off* fast");
        let opencode = json!({"id": "opencode/deepseek", "name": "DeepSeek", "provider_name": "OpenCode"});
        assert_eq!(model_line(&opencode), "opencode/deepseek\tOpenCode / DeepSeek");
    }

    #[test]
    fn only_a_short_answer_about_a_limit_counts_as_a_failed_start() {
        assert!(says_limit("You've hit your usage limit. Try again at 3 PM."));
        assert!(says_limit("Error: RESOURCE_EXHAUSTED"));
        assert!(!says_limit("I read the code. The parser is fine."));
        assert!(!says_limit(&format!("The rate limit middleware {}", "is described here. ".repeat(40))));
    }
}
