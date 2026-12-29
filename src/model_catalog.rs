//! The model catalog: the models of every enabled connector, with their
//! providers, efforts and other choices, read without a chat and kept in the
//! profile. Agents read it with `af models`, roles and groups with the model
//! picker. See `docs/model-catalog.md`.

use crate::acp::{self, Launch};
use crate::agents::{self, AgentId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A list older than this is read again.
pub const STALE: Duration = Duration::from_secs(60 * 60);
/// How often the background check looks for stale lists.
const CHECK: Duration = Duration::from_secs(30);
/// The first background check waits for the start of the app.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// A failed refresh is repeated by itself only after this pause.
const RETRY: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(30);
const OPTION_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_MODELS: usize = 2000;
const MAX_TEXT: usize = 200;
const FILE: &str = "models.json";
const FOLDER: &str = "model-catalog";

/// One choice of a model setting, such as an effort.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// A further setting of a model, such as Fast.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// What `af new --model` and a role take.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What `--effort` takes for this model. Empty when the connector has no
    /// effort setting for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<Choice>,
    /// The effort that a new session takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ModelOption>,
}

impl Model {
    #[must_use]
    pub fn offers_effort(&self, effort: &str) -> bool {
        self.efforts.is_empty() || self.efforts.iter().any(|choice| choice.id == effort)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub message: String,
    pub at: DateTime<Utc>,
}

/// What the catalog knows about one connector, as it is kept on disk.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Entry {
    /// A digest of the command, arguments and Env of the last reading.
    launch: String,
    #[serde(default)]
    read_at: Option<DateTime<Utc>>,
    #[serde(default)]
    models: Vec<Model>,
    /// The last failed refresh, if it came after `read_at`.
    #[serde(default)]
    failure: Option<Failure>,
    /// Read it again at the next chance, for example after a sign-in.
    #[serde(skip)]
    invalid: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    connectors: HashMap<String, Entry>,
}

/// A connector as the catalog needs it.
#[derive(Clone)]
pub struct Connector {
    pub id: AgentId,
    pub name: String,
    pub launch: Result<Launch, String>,
}

/// The catalog of one connector, as callers see it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listing {
    pub connector: AgentId,
    pub name: String,
    pub template: String,
    /// `ready`, `refreshing`, `failed` or `unread`.
    pub state: String,
    pub refreshing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    #[serde(default)]
    pub models: Vec<Model>,
}

impl Listing {
    #[must_use]
    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.id == id)
    }

    /// Providers in the order of the list, with the number of their models.
    #[must_use]
    pub fn providers(&self) -> Vec<(String, String, usize)> {
        let mut providers: Vec<(String, String, usize)> = Vec::new();
        for model in &self.models {
            let Some(id) = &model.provider else { continue };
            match providers.iter_mut().find(|(known, ..)| known == id) {
                Some((_, _, count)) => *count += 1,
                None => {
                    let name = model.provider_name.clone().unwrap_or_else(|| id.clone());
                    providers.push((id.clone(), name, 1));
                }
            }
        }
        providers
    }

    /// Whether the catalog has a list to check a model against.
    #[must_use]
    pub fn known(&self) -> bool {
        self.read_at.is_some()
    }
}

struct Inner {
    entries: HashMap<AgentId, Entry>,
    refreshing: HashSet<AgentId>,
    next_check: Instant,
    revision: u64,
}

/// The catalogs of all connectors. Reads never wait for a connector: a
/// refresh runs on threads of its own, and the old list stays in use.
pub struct ModelCatalog {
    inner: Mutex<Inner>,
    file: Option<PathBuf>,
    folder: PathBuf,
    auto: AtomicBool,
}

impl ModelCatalog {
    /// `local` is the folder of the profile for machine files, such as
    /// `~/.akerflux/local`. Without it nothing is kept.
    #[must_use]
    pub fn open(local: Option<&Path>) -> Self {
        let file = local.map(|local| local.join(FILE));
        let saved = file
            .as_ref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
            .unwrap_or_default();
        let entries = saved
            .connectors
            .into_iter()
            .filter_map(|(id, entry)| Some((AgentId::parse(&id)?, entry)))
            .collect();
        let folder = local.map_or_else(
            || std::env::temp_dir().join(format!("akerflux-{FOLDER}")),
            |local| local.join(FOLDER),
        );
        Self {
            inner: Mutex::new(Inner {
                entries,
                refreshing: HashSet::new(),
                next_check: Instant::now() + FIRST_CHECK,
                revision: 0,
            }),
            file,
            folder,
            auto: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Turns on the refresh in the background, about once an hour. Only the
    /// server or the desktop does this.
    pub fn enable_auto(&self) {
        self.auto.store(true, Ordering::SeqCst);
    }

    /// Changes whenever a refresh starts or ends.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.lock().revision
    }

    #[must_use]
    pub fn refreshing(&self) -> usize {
        self.lock().refreshing.len()
    }

    /// The catalogs of these connectors, in their order.
    #[must_use]
    pub fn listing(&self, connectors: &[Connector]) -> Vec<Listing> {
        let inner = self.lock();
        connectors
            .iter()
            .map(|connector| {
                let entry = inner.entries.get(&connector.id);
                let refreshing = inner.refreshing.contains(&connector.id);
                let read_at = entry.and_then(|entry| entry.read_at);
                let failure = entry.and_then(|entry| entry.failure.clone());
                let state = match (refreshing, &failure, read_at) {
                    (true, ..) => "refreshing",
                    (false, Some(_), _) => "failed",
                    (false, None, Some(_)) => "ready",
                    (false, None, None) => "unread",
                };
                Listing {
                    connector: connector.id,
                    name: connector.name.clone(),
                    template: connector.id.template_key().to_owned(),
                    state: state.to_owned(),
                    refreshing,
                    read_at,
                    failure,
                    models: entry.map(|entry| entry.models.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Reads these connectors again, also when their lists are recent. A
    /// connector that is being read already is left alone.
    pub fn refresh(self: &Arc<Self>, connectors: Vec<Connector>) {
        for connector in connectors {
            self.start(connector);
        }
    }

    /// Reads the connectors whose lists are stale: never read, older than an
    /// hour, read with another command or Env, or marked invalid.
    pub fn refresh_stale(self: &Arc<Self>, connectors: Vec<Connector>) {
        let now = Utc::now();
        let stale = {
            let inner = self.lock();
            connectors
                .into_iter()
                .filter(|connector| {
                    !inner.refreshing.contains(&connector.id)
                        && is_stale(inner.entries.get(&connector.id), &fingerprint(&connector.launch), now)
                })
                .collect::<Vec<_>>()
        };
        self.refresh(stale);
    }

    /// Drops the lists of connectors that are not among these any more, such
    /// as removed or disabled ones. Lists still being read stay.
    pub fn forget_others(&self, connectors: &[Connector]) {
        let saved = {
            let mut inner = self.lock();
            let Inner { entries, refreshing, .. } = &mut *inner;
            let before = entries.len();
            entries.retain(|id, _| refreshing.contains(id) || connectors.iter().any(|known| known.id == *id));
            if entries.len() == before {
                return;
            }
            inner.revision = inner.revision.wrapping_add(1);
            saved(&inner.entries)
        };
        self.save(&saved);
    }

    fn save(&self, saved: &Saved) {
        if let Some(file) = &self.file
            && let Err(error) = write_atomic(file, saved)
        {
            eprintln!("[models] {}: {error}", file.display());
        }
    }

    /// Marks a connector's list for a new reading, for example after a sign-in
    /// or a start that failed on its model.
    pub fn invalidate(&self, agent: AgentId) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&agent) {
            entry.invalid = true;
        }
        inner.next_check = Instant::now();
    }

    /// Marks the lists of every connector that runs this built-in adapter,
    /// after it was installed or updated.
    pub fn invalidate_template(&self, template: AgentId) {
        let mut inner = self.lock();
        let matches = |id: &AgentId| id.builtin_template() == template.builtin_template();
        for (_, entry) in inner.entries.iter_mut().filter(|(id, _)| matches(id)) {
            entry.invalid = true;
        }
        inner.next_check = Instant::now();
    }

    /// Marks every list whose last refresh failed, for example after a sign-in
    /// that does not name its connector.
    pub fn invalidate_failed(&self) {
        let mut inner = self.lock();
        for entry in inner.entries.values_mut().filter(|entry| entry.failure.is_some()) {
            entry.invalid = true;
        }
        inner.next_check = Instant::now();
    }

    /// Whether the background check should run now.
    #[must_use]
    pub fn due(&self) -> bool {
        if !self.auto.load(Ordering::SeqCst) {
            return false;
        }
        let mut inner = self.lock();
        if Instant::now() < inner.next_check {
            return false;
        }
        inner.next_check = Instant::now() + CHECK;
        true
    }

    fn start(self: &Arc<Self>, connector: Connector) {
        {
            let mut inner = self.lock();
            if !inner.refreshing.insert(connector.id) {
                return;
            }
            inner.revision = inner.revision.wrapping_add(1);
        }
        let catalog = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name(format!("akerflux-models-{}", connector.id.template_key()))
            .spawn(move || {
                let launch_key = fingerprint(&connector.launch);
                let result = connector
                    .launch
                    .clone()
                    .and_then(|launch| read(connector.id, launch, &catalog.folder));
                catalog.finish(connector.id, launch_key, result);
            });
        if let Err(error) = spawned {
            self.finish(connector.id, String::new(), Err(format!("could not start a thread: {error}")));
        }
    }

    fn finish(&self, agent: AgentId, launch: String, result: Result<Vec<Model>, String>) {
        let saved = {
            let mut inner = self.lock();
            inner.refreshing.remove(&agent);
            inner.revision = inner.revision.wrapping_add(1);
            let entry = inner.entries.entry(agent).or_default();
            match result {
                Ok(models) => {
                    *entry = Entry {
                        launch,
                        read_at: Some(Utc::now()),
                        models,
                        failure: None,
                        invalid: false,
                    };
                }
                // A failure is no proof that models are gone, also after the
                // command changed: the last list stays with its age.
                Err(message) => {
                    entry.failure = Some(Failure { message, at: Utc::now() });
                    entry.invalid = false;
                    entry.launch = launch;
                }
            }
            saved(&inner.entries)
        };
        self.save(&saved);
    }
}

fn saved(entries: &HashMap<AgentId, Entry>) -> Saved {
    let connectors = entries.iter().map(|(id, entry)| (id.as_str().into_owned(), entry.clone())).collect();
    Saved { connectors }
}

fn is_stale(entry: Option<&Entry>, launch: &str, now: DateTime<Utc>) -> bool {
    let Some(entry) = entry else { return true };
    if entry.invalid || entry.launch != launch {
        return true;
    }
    let older = |at: DateTime<Utc>, span: Duration| {
        (now - at).to_std().unwrap_or_default() >= span
    };
    match (&entry.failure, entry.read_at) {
        (Some(failure), _) => older(failure.at, RETRY),
        (None, Some(read_at)) => older(read_at, STALE),
        (None, None) => true,
    }
}

/// A digest, so that keys in the Env are not written to the file.
fn fingerprint(launch: &Result<Launch, String>) -> String {
    let text = match launch {
        Ok(launch) => format!("{:?}\0{:?}\0{:?}", launch.command, launch.args, launch.env),
        Err(error) => error.clone(),
    };
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn write_atomic(file: &Path, saved: &Saved) -> Result<(), String> {
    let bytes = serde_json::to_vec(saved).map_err(|error| error.to_string())?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = file.with_extension("json.tmp");
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, file).map_err(|error| error.to_string())
}

/// Reads the models of one connector. Blocks; call it from a thread of its own.
fn read(agent: AgentId, launch: Launch, folder: &Path) -> Result<Vec<Model>, String> {
    std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let template = agent.builtin_template();
    if template == Some(AgentId::Antigravity)
        && let Some(position) = launch.args.iter().position(|arg| arg == "acp")
    {
        return read_antigravity(&launch, position, folder);
    }
    read_acp(template, launch, folder)
}

/// `agy models` lists the models without the saved conversation that an ACP
/// session would leave. `position` is the place of `acp` in the arguments.
fn read_antigravity(launch: &Launch, position: usize, folder: &Path) -> Result<Vec<Model>, String> {
    let mut command = std::process::Command::new(&launch.command);
    command
        .args(&launch.args[..position])
        .arg("models")
        .current_dir(folder)
        .env_remove("AKERFLUX_GRANT")
        .envs(launch.env.iter().map(|(key, value)| (key, value)));
    let output = agents::output_with_timeout(&mut command, TIMEOUT)
        .ok_or("`models` gave no answer. Check the Google sign-in.")?;
    let models = antigravity_models(&String::from_utf8_lossy(&output));
    if models.is_empty() {
        return Err("`models` listed no models. Check the Google sign-in.".into());
    }
    Ok(models)
}

const EFFORT_ORDER: [&str; 10] =
    ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent", "default"];

/// Decodes `agy models`: one `ID<TAB>Name` line for each model and effort,
/// such as `gemini-4-neon-high<TAB>Gemini Neon (High)`.
fn antigravity_models(text: &str) -> Vec<Model> {
    let mut models: Vec<Model> = Vec::new();
    for line in text.lines() {
        let Some((id, name)) = line.split_once('\t') else { continue };
        let (id, name) = (clean(id), clean(name));
        if id.is_empty() || id.contains(char::is_whitespace) {
            continue;
        }
        let split = name.strip_suffix(')').and_then(|name| name.rsplit_once(" (")).and_then(
            |(base, effort)| {
                let effort = effort.to_lowercase();
                let base_id = id.strip_suffix(&format!("-{effort}"))?;
                EFFORT_ORDER.contains(&effort.as_str()).then(|| (base_id.to_owned(), base.to_owned(), effort))
            },
        );
        let (base_id, base_name, effort) = match split {
            Some((base_id, base_name, effort)) => (base_id, base_name, Some(effort)),
            None => (id.clone(), name.clone(), None),
        };
        let index = match models.iter().position(|model| model.id == base_id) {
            Some(index) => index,
            None => {
                models.push(Model { id: base_id, name: base_name, ..Model::default() });
                models.len() - 1
            }
        };
        if let Some(effort) = effort
            && !models[index].efforts.iter().any(|choice| choice.id == effort)
        {
            let name = effort_name(&effort);
            models[index].efforts.push(Choice { id: effort, name });
        }
    }
    for model in &mut models {
        model.efforts.sort_by_key(|choice| EFFORT_ORDER.iter().position(|known| *known == choice.id));
    }
    models
}

fn effort_name(id: &str) -> String {
    let mut characters = id.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}

/// Opens a session without a prompt, chooses each model once to read its
/// efforts and settings, and removes the session again.
fn read_acp(template: Option<AgentId>, launch: Launch, folder: &Path) -> Result<Vec<Model>, String> {
    let connection = acp::Connection::spawn(launch.current_dir(folder)).map_err(describe)?;
    let result = session_models(&connection, template, folder);
    let _ = connection.shutdown();
    result.map_err(describe)
}

fn session_models(
    connection: &acp::Connection,
    template: Option<AgentId>,
    folder: &Path,
) -> acp::Result<Vec<Model>> {
    let request = acp::wire::InitializeRequest::new(acp::wire::ProtocolVersion::V1)
        .client_capabilities(acp::wire::client_capabilities())
        .client_info(acp::wire::client_info());
    let request = serde_json::to_value(request).unwrap_or(Value::Null);
    let initialized = connection.control_request("initialize", &request, TIMEOUT)?;
    let capabilities = initialized.get("agentCapabilities").cloned().unwrap_or(Value::Null);
    let mut params = json!({ "cwd": folder, "mcpServers": [] });
    if template == Some(AgentId::Codex) {
        // Codex keeps no thread for an ephemeral session.
        params["_meta"] = json!({ "codex": { "ephemeral": true } });
    }
    let session = connection.control_request("session/new", &params, TIMEOUT)?;
    let id = session.get("sessionId").cloned().unwrap_or(Value::Null);
    let models = models_of_session(&session, |config, model| {
        let params = json!({ "sessionId": id, "configId": config, "value": model });
        connection
            .control_request("session/set_config_option", &params, OPTION_TIMEOUT)
            .ok()
            .map(|response| response.get("configOptions").cloned().unwrap_or(Value::Null))
    });
    let session_capabilities = capabilities.get("sessionCapabilities").cloned().unwrap_or(Value::Null);
    let end = if session_capabilities.get("delete").is_some() {
        Some("session/delete")
    } else if session_capabilities.get("close").is_some() {
        Some("session/close")
    } else {
        None
    };
    if let Some(method) = end {
        let _ = connection.control_request(method, &json!({ "sessionId": id }), OPTION_TIMEOUT);
    }
    Ok(models)
}

fn describe(error: acp::Error) -> String {
    match error {
        acp::Error::Rpc { error, .. } if error.code == agents::AUTH_REQUIRED => "Sign-in required.".into(),
        error => error.to_string(),
    }
}

/// One `select` entry of `configOptions`.
struct Select {
    id: String,
    name: String,
    category: String,
    current: Option<String>,
    choices: Vec<(Choice, Option<String>)>,
}

fn selects(options: &Value) -> Vec<Select> {
    let Some(options) = options.as_array() else { return Vec::new() };
    options
        .iter()
        .filter(|option| option.get("type").and_then(Value::as_str) == Some("select"))
        .filter_map(|option| {
            let mut choices = Vec::new();
            for entry in option.get("options").and_then(Value::as_array).into_iter().flatten() {
                match entry.get("options").and_then(Value::as_array) {
                    Some(group) => choices.extend(group.iter().filter_map(choice)),
                    None => choices.extend(choice(entry)),
                }
            }
            Some(Select {
                id: text(option, "id")?,
                name: text(option, "name").unwrap_or_default(),
                category: text(option, "category").unwrap_or_default(),
                current: text(option, "currentValue"),
                choices,
            })
        })
        .collect()
}

fn choice(entry: &Value) -> Option<(Choice, Option<String>)> {
    let id = text(entry, "value")?;
    let name = text(entry, "name").unwrap_or_else(|| id.clone());
    Some((Choice { id, name }, text(entry, "description")))
}

fn text(value: &Value, key: &str) -> Option<String> {
    let text = clean(value.get(key)?.as_str()?);
    (!text.is_empty()).then_some(text)
}

fn clean(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().filter(|character| !character.is_control()).take(MAX_TEXT).collect()
}

/// The models of a new session. `choose` picks a model and returns the
/// `configOptions` that follow, or `None` when the adapter refused.
fn models_of_session(session: &Value, mut choose: impl FnMut(&str, &str) -> Option<Value>) -> Vec<Model> {
    let options = session.get("configOptions").cloned().unwrap_or(Value::Null);
    let first = selects(&options);
    let Some(model_option) = first.iter().find(|option| option.category == "model") else {
        return legacy_models(session);
    };
    let mut models = Vec::new();
    for (index, (model, description)) in model_option.choices.iter().take(MAX_MODELS).enumerate() {
        let current = model_option.current.as_deref() == Some(model.id.as_str());
        // The first model can still be chosen without a request when it is
        // the current one; later ones may follow another model.
        let settings = if current && index == 0 {
            Some(options.clone())
        } else {
            choose(&model_option.id, &model.id)
        };
        let settings = settings.map(|settings| selects(&settings)).unwrap_or_default();
        let effort = settings.iter().find(|option| option.category == "thought_level");
        models.push(Model {
            id: model.id.clone(),
            name: model.name.clone(),
            description: description.clone(),
            efforts: effort
                .map(|option| option.choices.iter().map(|(choice, _)| choice.clone()).collect())
                .unwrap_or_default(),
            default_effort: effort.and_then(|option| option.current.clone()),
            options: settings
                .iter()
                .filter(|option| {
                    !matches!(option.category.as_str(), "model" | "thought_level") && !option.category.contains("mode")
                })
                .map(|option| ModelOption {
                    id: option.id.clone(),
                    name: option.name.clone(),
                    current: option.current.clone(),
                    choices: option.choices.iter().map(|(choice, _)| choice.clone()).collect(),
                })
                .collect(),
            ..Model::default()
        });
    }
    add_providers(&mut models);
    models
}

/// Adapters before `configOptions` list models under `models`.
fn legacy_models(session: &Value) -> Vec<Model> {
    let listed = session.pointer("/models/availableModels").and_then(Value::as_array);
    let mut models = listed
        .into_iter()
        .flatten()
        .take(MAX_MODELS)
        .filter_map(|model| {
            let id = text(model, "modelId")?;
            Some(Model {
                name: text(model, "name").unwrap_or_else(|| id.clone()),
                description: text(model, "description"),
                id,
                ..Model::default()
            })
        })
        .collect::<Vec<_>>();
    add_providers(&mut models);
    models
}

/// When every model ID starts with a provider and `/`, as in OpenCode, the
/// provider is that part. A name `Provider / Model` gives both names.
fn add_providers(models: &mut [Model]) {
    if models.is_empty() || !models.iter().all(|model| model.id.contains('/')) {
        return;
    }
    for model in models {
        let provider = model.id.split_once('/').map(|(provider, _)| provider.to_owned());
        if let Some((provider_name, name)) = model.name.split_once(" / ") {
            model.provider_name = Some(provider_name.trim().to_owned());
            model.name = name.trim().to_owned();
        }
        model.provider = provider;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(id: &str, category: &str, current: &str, values: &[&str]) -> Value {
        json!({
            "id": id, "name": id, "category": category, "type": "select", "currentValue": current,
            "options": values.iter().map(|value| json!({"value": value, "name": value})).collect::<Vec<_>>()
        })
    }

    #[test]
    fn antigravity_ids_split_into_models_and_efforts() {
        let text = "Fetching available models...\n\
            gemini-4-neon-high\tGemini Neon (High)\n\
            gemini-4-neon-xhigh\tGemini Neon (XHigh)\n\
            gemini-4-neon-low\tGemini Neon (Low)\n\
            gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
            claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n";
        let models = antigravity_models(text);
        let ids = models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["gemini-4-neon", "gemini-pro-orchestrator", "claude-opus-5-5"]);
        assert_eq!(models[0].name, "Gemini Neon");
        let efforts = models[0].efforts.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>();
        assert_eq!(efforts, ["low", "high", "xhigh"], "in the usual order");
        assert_eq!(models[1].name, "Orchestrator (Carbon)", "a name in brackets that is no effort stays");
        assert!(models[1].efforts.is_empty());
        assert!(models.iter().all(|model| model.provider.is_none()), "Antigravity has no providers");
    }

    #[test]
    fn each_model_gets_the_efforts_that_follow_its_choice() {
        let session = json!({
            "sessionId": "s",
            "configOptions": [
                select("model", "model", "a", &["a", "b"]),
                select("effort", "thought_level", "high", &["low", "high"]),
                select("mode", "mode", "auto", &["auto", "plan"]),
            ]
        });
        let mut asked = Vec::new();
        let models = models_of_session(&session, |config, model| {
            asked.push((config.to_owned(), model.to_owned()));
            Some(json!([
                select("model", "model", model, &["a", "b"]),
                select("effort", "thought_level", "medium", &["low", "medium", "max"]),
                select("fast", "speed", "off", &["off", "on"]),
            ]))
        });
        assert_eq!(asked, [("model".to_owned(), "b".to_owned())], "the current first model needs no request");
        assert_eq!(models[0].efforts.len(), 2);
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
        assert!(models[0].options.is_empty(), "modes are not model settings");
        let efforts = models[1].efforts.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>();
        assert_eq!(efforts, ["low", "medium", "max"]);
        assert_eq!(models[1].options[0].id, "fast");
        assert!(models[1].offers_effort("max") && !models[1].offers_effort("high"));
    }

    #[test]
    fn a_provider_comes_from_the_model_id_and_name() {
        let session = json!({
            "configOptions": [{
                "id": "model", "category": "model", "type": "select", "currentValue": "x/one",
                "options": [
                    {"value": "x/one", "name": "Ex / One"},
                    {"value": "y/two", "name": "Two"}
                ]
            }]
        });
        let models = models_of_session(&session, |_, _| None);
        assert_eq!(models[0].provider.as_deref(), Some("x"));
        assert_eq!((models[0].provider_name.as_deref(), models[0].name.as_str()), (Some("Ex"), "One"));
        assert_eq!((models[1].provider.as_deref(), models[1].provider_name.as_deref()), (Some("y"), None));
        assert!(models[1].efforts.is_empty(), "a refused choice keeps the model without efforts");
    }

    #[test]
    fn adapters_without_config_options_list_legacy_models() {
        let session = json!({"models": {"currentModelId": "m", "availableModels": [
            {"modelId": "m", "name": "M", "description": "Fast"}, {"name": "no ID"}
        ]}});
        let models = models_of_session(&session, |_, _| panic!("nothing to choose"));
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].description.as_deref(), Some("Fast"));
    }

    #[test]
    fn a_list_is_stale_when_old_failed_long_ago_or_read_with_another_command() {
        let now = Utc::now();
        let launch = fingerprint(&Ok(Launch::new("agent")));
        let entry = |read: i64, failed: Option<i64>| Entry {
            launch: launch.clone(),
            read_at: Some(now - chrono::Duration::minutes(read)),
            models: Vec::new(),
            failure: failed.map(|minutes| Failure { message: "x".into(), at: now - chrono::Duration::minutes(minutes) }),
            invalid: false,
        };
        assert!(is_stale(None, &launch, now));
        assert!(!is_stale(Some(&entry(10, None)), &launch, now));
        assert!(is_stale(Some(&entry(61, None)), &launch, now));
        assert!(is_stale(Some(&entry(10, None)), &fingerprint(&Ok(Launch::new("other"))), now));
        assert!(!is_stale(Some(&entry(120, Some(2))), &launch, now), "a failure waits before a retry");
        assert!(is_stale(Some(&entry(120, Some(11))), &launch, now));
        assert!(is_stale(Some(&Entry { invalid: true, ..entry(1, None) }), &launch, now));
    }

    #[test]
    fn a_failed_refresh_keeps_the_list_and_the_file_survives_a_restart() {
        let folder = tempfile::tempdir().expect("folder");
        let catalog = ModelCatalog::open(Some(folder.path()));
        let launch = Ok(Launch::new("agent"));
        let key = fingerprint(&launch);
        let model = Model { id: "m".into(), name: "M".into(), ..Model::default() };
        catalog.finish(AgentId::Codex, key.clone(), Ok(vec![model.clone()]));
        catalog.finish(AgentId::Codex, key, Err("Sign-in required.".into()));
        let connector = Connector { id: AgentId::Codex, name: "Codex".into(), launch };
        let listing = &ModelCatalog::open(Some(folder.path())).listing(std::slice::from_ref(&connector))[0];
        assert_eq!(listing.state, "failed");
        assert_eq!(listing.models, [model]);
        assert!(listing.read_at.is_some());
        assert_eq!(listing.failure.as_ref().map(|failure| failure.message.as_str()), Some("Sign-in required."));
        let shown = std::fs::read_to_string(folder.path().join(FILE)).expect("file");
        assert!(!shown.contains("agent"), "the command is kept as a digest: {shown}");
    }

    #[test]
    fn a_refresh_replaces_the_list_and_gone_connectors_leave_the_catalog() {
        let folder = tempfile::tempdir().expect("folder");
        let catalog = ModelCatalog::open(Some(folder.path()));
        let launch = Ok(Launch::new("agent"));
        let key = fingerprint(&launch);
        let model = |id: &str| Model { id: id.into(), name: id.into(), ..Model::default() };
        let mut first = vec![model("x/one"), model("y/two"), model("y/three")];
        add_providers(&mut first);
        catalog.finish(AgentId::OpenCode, key.clone(), Ok(first));
        catalog.finish(AgentId::Codex, key.clone(), Ok(vec![model("gpt")]));
        let mut second = vec![model("x/one"), model("x/four")];
        add_providers(&mut second);
        catalog.finish(AgentId::OpenCode, key, Ok(second));
        let connector = |id: AgentId| Connector { id, name: id.display_name().into(), launch: launch.clone() };
        let listing = &catalog.listing(&[connector(AgentId::OpenCode)])[0];
        let ids = listing.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, ["x/one", "x/four"], "a model that is gone leaves");
        let providers = listing.providers().into_iter().map(|(id, ..)| id).collect::<Vec<_>>();
        assert_eq!(providers, ["x"], "so does a provider without models");

        // Codex was disabled or removed.
        catalog.forget_others(&[connector(AgentId::OpenCode)]);
        let reopened = ModelCatalog::open(Some(folder.path()));
        let codex = &reopened.listing(&[connector(AgentId::Codex)])[0];
        assert_eq!((codex.state.as_str(), codex.models.len()), ("unread", 0), "its list is not kept either");
        assert_eq!(reopened.listing(&[connector(AgentId::OpenCode)])[0].models.len(), 2);
    }

    #[test]
    fn an_adapter_update_marks_only_the_connectors_that_run_it() {
        let catalog = ModelCatalog::open(None);
        let key = fingerprint(&Ok(Launch::new("agent")));
        let own_codex = AgentId::parse("codex:51a0d63efd70d4a1").expect("a connector of its own");
        for agent in [AgentId::Codex, own_codex, AgentId::ClaudeCode] {
            catalog.finish(agent, key.clone(), Ok(vec![Model::default()]));
        }
        catalog.invalidate_template(AgentId::Codex);
        let inner = catalog.lock();
        let invalid = |agent: AgentId| inner.entries[&agent].invalid;
        assert!(invalid(AgentId::Codex) && invalid(own_codex));
        assert!(!invalid(AgentId::ClaudeCode));
    }
}
