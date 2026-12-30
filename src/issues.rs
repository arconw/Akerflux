//! Issues of a project: a task list that agents and the user share.
//!
//! Every issue is a folder with the user's text, an append-only file of
//! replies, and pictures. The folder of all issues is in the profile, or in the
//! project when somebody chose that. Whether a project has issues at all is
//! recorded in the profile only, so a cloned repository cannot turn them on.

use crate::aliases::is_hidden;
use crate::domain::ThreadId;
use crate::project_folders::{ProjectFolders, private_dir, write_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

const SETTINGS: &str = "issues.json";
const FOLDER: &str = "issues";
const BOARD: &str = "board.json";
const ISSUE: &str = "issue.md";
const REPLIES: &str = "replies.jsonl";
const DRAFT: &str = "agent-draft";
/// Pasted pictures, below the folder of an issue.
pub const FILES: &str = "files";
const MAX_TITLE: usize = 200;
const MAX_NAME: usize = 40;
const MAX_RULE: usize = 300;
const EXECUTORS: &str = "executors";
const MAX_EXECUTORS: usize = 20;
const MAX_STATUSES: usize = 20;
const MAX_CATEGORIES: usize = 50;
const MAX_ISSUES: usize = 5000;
const MAX_TEXT: usize = 256 * 1024;
const MAX_REPLY: usize = 64 * 1024;
const MAX_REPLIES: u64 = 8 * 1024 * 1024;

/// Kept in the profile, never in the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Unset until somebody decides. The first issue of an agent turns it on.
    pub enabled: Option<bool>,
    /// A folder in the project. Without one the issues are in the profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// What an agent changes only after it asked the user.
    pub set_by_user: ByUser,
}

/// Whether the user chose something by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ByUser {
    /// The switch and the folder.
    pub settings: bool,
    pub board: bool,
    /// The issues and categories with executors that the user chose.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub issues: BTreeSet<u64>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub categories: BTreeSet<String>,
}

/// A role or group that can work on an issue. The first one without a
/// condition is the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Executor {
    pub name: String,
    /// When to take it, in the words of the user. An agent reads and decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// One line for people: “pair, or developer if “only docs change””.
#[must_use]
pub fn executors_text(list: &[Executor]) -> String {
    let entry = |entry: &Executor| match &entry.when {
        Some(when) => format!("{} if “{when}”", entry.name),
        None => entry.name.clone(),
    };
    list.iter().map(entry).collect::<Vec<_>>().join(", or ")
}

fn check_executors(list: &[Executor]) -> Result<(), String> {
    if list.len() > MAX_EXECUTORS {
        return Err(format!("There can be up to {MAX_EXECUTORS} executors."));
    }
    list.iter().try_for_each(|entry| {
        check_line("An executor", &entry.name, MAX_NAME)?;
        if entry.name.contains([':', '#']) {
            return Err(format!("“{}” is not the name of a role or group.", entry.name));
        }
        entry.when.as_deref().map_or(Ok(()), |when| check_line("A condition", when, MAX_RULE))
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub name: String,
    /// Whether the list shows this status folded at first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
    /// What agents do with an issue here.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    /// The earlier name in a change of the board. It is not saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
}

/// The order of the statuses is the pipeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub statuses: Vec<Status>,
    #[serde(default)]
    pub categories: Vec<String>,
    /// How the list marks an issue that waits for an answer of the user.
    #[serde(default = "default_mark")]
    pub mark: Option<String>,
    /// Who works on the issues of a category that name nobody themselves.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub executors: BTreeMap<String, Vec<Executor>>,
    /// What this version does not know. It stays in the file.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

fn default_mark() -> Option<String> {
    Some("Waiting for you".into())
}

impl Default for Board {
    fn default() -> Self {
        let status = |name: &str| Status {
            name: name.into(),
            folded: name == "Archive",
            ..Default::default()
        };
        Self {
            statuses: ["To do", "In progress", "Test", "Done", "Archive"].map(status).into(),
            categories: Vec::new(),
            mark: default_mark(),
            executors: BTreeMap::new(),
            other: BTreeMap::new(),
        }
    }
}

impl Board {
    fn check(&self) -> Result<(), String> {
        if self.statuses.is_empty() || self.statuses.len() > MAX_STATUSES {
            return Err(format!("A board has 1 to {MAX_STATUSES} statuses."));
        }
        if self.categories.len() > MAX_CATEGORIES {
            return Err(format!("A board has up to {MAX_CATEGORIES} categories."));
        }
        for (index, status) in self.statuses.iter().enumerate() {
            check_line("A status", &status.name, MAX_NAME)?;
            if !status.rule.is_empty() {
                check_line("A rule", &status.rule, MAX_RULE)?;
            }
            if self.statuses[..index].iter().any(|other| same(&other.name, &status.name)) {
                return Err(format!("Two statuses have the name “{}”.", status.name));
            }
        }
        self.mark.as_deref().map_or(Ok(()), |mark| check_line("The mark", mark, MAX_NAME))?;
        self.categories
            .iter()
            .chain(self.executors.keys())
            .try_for_each(|category| check_line("A category", category, MAX_NAME))?;
        self.executors.values().try_for_each(|list| check_executors(list))
    }

    /// The executors of a category, with its name as it is on the board.
    #[must_use]
    pub fn executors_of(&self, category: &str) -> Option<(&str, &[Executor])> {
        let found = self.executors.iter().find(|(name, _)| same(name, category.trim()));
        found.map(|(name, list)| (name.as_str(), list.as_slice()))
    }

    /// Who works on an issue, and the category that says so if the issue does
    /// not name anybody itself.
    #[must_use]
    pub fn who<'a>(&'a self, issue: &'a Issue) -> (Option<&'a str>, &'a [Executor]) {
        if !issue.executors.is_empty() {
            return (None, &issue.executors);
        }
        let inherited = issue.category.as_deref().and_then(|name| self.executors_of(name));
        inherited.map_or((None, &[]), |(name, list)| (Some(name), list))
    }

    fn status(&self, name: &str) -> Result<&str, String> {
        let found = self.statuses.iter().find(|status| same(&status.name, name.trim()));
        found.map(|status| status.name.as_str()).ok_or_else(|| {
            let names = self.statuses.iter().map(|status| status.name.as_str());
            format!("There is no status “{name}”. Use one of: {}.", names.collect::<Vec<_>>().join(", "))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub id: u64,
    pub title: String,
    pub status: String,
    pub category: Option<String>,
    /// An agent asked something and waits for the user.
    pub waiting: bool,
    /// Its own executors. Without any, those of the category count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executors: Vec<Executor>,
}

/// The chat that wrote something. Without one it was the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub chat: ThreadId,
    pub title: String,
}

/// A line of the replies: a reply, a move to another status, or a new chat
/// that works on the issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The chat that does the work, if that is not the author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Author>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Earlier replies did not record whether they asked a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Details {
    pub issue: Issue,
    pub text: String,
    pub entries: Vec<Entry>,
    /// The folder of this issue.
    pub folder: PathBuf,
}

/// What a caller sets. Everything else stays as it is on the disk.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Change {
    pub title: Option<String>,
    pub status: Option<String>,
    /// An empty name removes the category.
    pub category: Option<String>,
    pub text: Option<String>,
    pub waiting: Option<bool>,
    /// The chat that works on the issue from now on.
    pub work: Option<Author>,
    /// The text that the caller started from.
    pub text_was: Option<String>,
    /// Name and PNG of pictures for the `files` folder.
    #[serde(with = "crate::desktop_sync::named_bytes64")]
    pub pictures: Vec<(String, Vec<u8>)>,
    /// An empty list goes back to the executors of the category.
    pub executors: Option<Vec<Executor>>,
    /// The user chose the executors, so agents ask before they change them.
    pub by_user: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Listing {
    pub board: Board,
    pub issues: Vec<Issue>,
}

/// Issues that were read before, with the time and size of their files.
pub type Cache = HashMap<u64, (Option<SystemTime>, u64, Issue)>;

fn same(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

fn check_line(what: &str, text: &str, limit: usize) -> Result<(), String> {
    if text.trim().is_empty() || text.chars().count() > limit || text.chars().any(is_hidden) {
        return Err(format!(
            "{what} must be one line of up to {limit} characters without hidden characters."
        ));
    }
    Ok(())
}

fn check_commit(commit: &str) -> Result<(), String> {
    let hash = (7..=64).contains(&commit.len())
        && commit.chars().all(|character| character.is_ascii_hexdigit());
    hash.then_some(()).ok_or_else(|| "A commit is a hash of at least 7 characters.".into())
}

/// `issue.md`: settings between two `---` lines, then the user's text.
struct File<'a> {
    fields: Vec<Field<'a>>,
    text: &'a str,
}

struct Field<'a> {
    /// Empty for lines before the first key.
    key: &'a str,
    value: String,
    /// The lines as they are in the file, until the value changes. This keeps
    /// lists and comments that Akerflux does not know.
    lines: Option<Cow<'a, str>>,
}

/// `- NAME` or `- NAME: "CONDITION"`. What does not look like this is kept as
/// a name, so the user sees that something is wrong with it.
fn parse_executor(item: &str) -> Option<Executor> {
    let (name, when) = item.split_once(':').unwrap_or((item, ""));
    let name = name.split(" #").next().unwrap_or_default().trim().trim_matches(['"', '\'']);
    let when = when.trim();
    let quoted = when.starts_with('"').then(|| serde_json::from_str::<String>(when).ok());
    let when = quoted.flatten().unwrap_or_else(|| when.trim_matches('\'').to_owned());
    let when = clean(when.trim(), MAX_RULE);
    let name = clean(name, MAX_NAME);
    (!name.is_empty()).then(|| Executor { name, when: Some(when).filter(|when| !when.is_empty()) })
}

impl<'a> File<'a> {
    /// Never fails, because people write these files by hand too.
    fn parse(content: &'a str) -> Self {
        let head = content.strip_prefix("---").and_then(|rest| rest.split_once('\n'));
        let Some((_, rest)) = head.filter(|(line, _)| line.trim().is_empty()) else {
            return Self { fields: Vec::new(), text: content };
        };
        let mut fields = Vec::<Field>::new();
        let (mut start, mut field_start) = (0, 0);
        for line in rest.split_inclusive('\n') {
            let end = start + line.len();
            if line.trim_end() == "---" {
                return Self { fields, text: &rest[end..] };
            }
            let own = !line.starts_with(|c: char| c.is_whitespace() || c == '#' || c == '-');
            let pair = line.split_once(':').filter(|_| own);
            if pair.is_some() || fields.is_empty() {
                let (key, value) = pair.map_or(("", ""), |(key, value)| (key.trim(), value.trim()));
                let quoted = value.starts_with('"').then(|| serde_json::from_str(value).ok());
                let value = quoted.flatten().unwrap_or_else(|| value.to_owned());
                fields.push(Field { key, value, lines: None });
                field_start = start;
            }
            // Lines without a key of their own belong to the key above them.
            if let Some(field) = fields.last_mut() {
                field.lines = Some(rest[field_start..end].into());
            }
            start = end;
        }
        Self { fields: Vec::new(), text: content }
    }

    fn get(&self, key: &str) -> Option<&str> {
        let found = self.fields.iter().find(|field| field.key == key);
        found.map(|field| field.value.as_str()).filter(|value| !value.is_empty())
    }

    fn set(&mut self, key: &'static str, value: &str) {
        self.fields.retain(|field| field.key != key || !value.is_empty());
        match self.fields.iter_mut().find(|field| field.key == key) {
            Some(field) if field.value == value => {}
            Some(field) => (field.value, field.lines) = (value.to_owned(), None),
            None if value.is_empty() => {}
            None => self.fields.push(Field { key, value: value.to_owned(), lines: None }),
        }
    }

    fn executors(&self) -> Vec<Executor> {
        let Some(field) = self.fields.iter().find(|field| field.key == EXECUTORS) else {
            return Vec::new();
        };
        let lines = field.lines.as_deref().unwrap_or_default().lines().skip(1);
        let items = lines.filter_map(|line| line.trim_start().strip_prefix("- "));
        // `executors: [pair, developer]` is the same list on one line.
        let short = field.value.trim_matches(['[', ']']).split(',');
        short.chain(items).filter_map(parse_executor).collect()
    }

    fn set_executors(&mut self, list: &[Executor]) {
        if self.executors() == list {
            return;
        }
        let place = self.fields.iter().position(|field| field.key == EXECUTORS);
        if let Some(place) = place {
            self.fields.remove(place);
        }
        if list.is_empty() {
            return;
        }
        let mut lines = format!("{EXECUTORS}:\n");
        for Executor { name, when } in list {
            let when = when.as_ref().map(|when| format!(": {}", serde_json::json!(when)));
            lines.push_str(&format!("  - {name}{}\n", when.unwrap_or_default()));
        }
        let field = Field { key: EXECUTORS, value: String::new(), lines: Some(lines.into()) };
        self.fields.insert(place.unwrap_or(self.fields.len()), field);
    }

    fn render(&self) -> String {
        let mut content = String::from("---\n");
        for Field { key, value, lines } in &self.fields {
            if let Some(lines) = lines {
                content.push_str(lines);
                continue;
            }
            // Quoted text is valid YAML, so other tools can read the file.
            let plain = value.starts_with(char::is_alphanumeric)
                && value.chars().all(|c| c.is_alphanumeric() || " -_.,()/".contains(c));
            let value = if plain { value.clone() } else { serde_json::json!(value).to_string() };
            content.push_str(&format!("{key}: {value}\n"));
        }
        content + "---\n" + self.text
    }

    fn draft_signature(&self, project: &Path, id: u64, creator: ThreadId) -> String {
        let mut digest = Sha256::new();
        digest.update(project.as_os_str().as_encoded_bytes());
        digest.update([0]);
        digest.update(id.to_le_bytes());
        digest.update(creator.get().to_le_bytes());
        digest.update(self.render());
        format!("{:x}", digest.finalize())
    }

    fn set_draft(&mut self, project: &Path, id: u64, creator: ThreadId) {
        let signature = self.draft_signature(project, id, creator);
        self.set(DRAFT, &signature);
    }

    fn issue(&self, id: u64, board: &Board) -> Issue {
        let line = self.text.lines().map(|line| line.trim_start_matches('#').trim());
        let title = self.get("title").or_else(|| line.into_iter().find(|line| !line.is_empty()));
        let title = title.map_or_else(|| format!("Issue {id}"), |title| clean(title, MAX_TITLE));
        let status = self.get("status").map(|name| match board.status(name) {
            Ok(known) => known.to_owned(),
            Err(_) => clean(name, MAX_NAME),
        });
        let first = || board.statuses.first().map(|status| status.name.clone()).unwrap_or_default();
        Issue {
            id,
            title,
            status: status.unwrap_or_else(first),
            category: self.get("category").map(|name| clean(name, MAX_NAME)),
            waiting: board.mark.is_some() && self.get("waiting") == Some("true"),
            executors: self.executors(),
        }
    }
}

fn clean(text: &str, limit: usize) -> String {
    text.chars().filter(|character| !is_hidden(*character)).take(limit).collect()
}

fn is_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_file())
}

fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_dir())
}

/// Reads a plain file. A link could lead out of the project.
fn read_file(path: &Path, limit: u64) -> Result<String, String> {
    if !is_file(path) {
        return Err("it is not a plain file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("it is larger than {} KB", limit / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".into())
}

/// The numbered folders, sorted.
fn numbers(root: &Path) -> Vec<u64> {
    let mut found = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            // `007` would be a second name for issue 7.
            name.parse::<u64>().ok().filter(|id| *id > 0 && id.to_string() == name)
        })
        .collect::<Vec<_>>();
    found.sort_unstable();
    found
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// The part of a chosen folder below the project.
fn folder_in_project(project: &Path, folder: &Path) -> Result<PathBuf, String> {
    let outside = || "The issues folder must be inside the project.".to_owned();
    let inner = if folder.is_absolute() {
        folder.strip_prefix(project).map_err(|_| outside())?
    } else {
        folder
    };
    let mut clean = PathBuf::new();
    for part in inner.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) if name != ".git" => clean.push(name),
            _ => return Err(outside()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Choose a folder below the project folder.".into());
    }
    Ok(clean)
}

/// Whether links on the way lead out of the project.
fn stays_inside(project: &Path, folder: &Path) -> bool {
    let real = folder.ancestors().find_map(|path| path.canonicalize().ok());
    matches!((real, project.canonicalize()), (Some(real), Ok(project)) if real.starts_with(&project))
}

/// Reads and writes the issues of every project. Without a root, for example
/// in tests, there are none.
#[derive(Default)]
pub struct IssueStore {
    folders: Option<ProjectFolders>,
    settings: BTreeMap<PathBuf, Settings>,
    /// Set in a window: the issues are the server's, and `settings` is a copy.
    remote: Option<crate::desktop_sync::RemoteCalls>,
}

impl IssueStore {
    /// The issues of a window's server.
    #[must_use]
    pub fn remote(calls: crate::desktop_sync::Calls) -> Self {
        Self { remote: Some(crate::desktop_sync::RemoteCalls(calls)), ..Self::default() }
    }

    fn forward<T: serde::de::DeserializeOwned>(&self, call: impl FnOnce() -> crate::desktop_sync::Call) -> Option<Result<T, String>> {
        let remote = self.remote.as_ref()?;
        Some(crate::desktop_sync::call_as(&*remote.0, call()))
    }

    /// Which projects have issues, and their settings, for windows.
    #[must_use]
    pub fn settings_map(&self) -> &BTreeMap<PathBuf, Settings> {
        &self.settings
    }

    /// Takes the settings that the server sent.
    pub fn mirror_settings(&mut self, settings: BTreeMap<PathBuf, Settings>) {
        self.settings = settings;
    }

    /// Reads which projects have issues, not the issues.
    pub fn open(root: &Path) -> Result<Self, String> {
        let folders = ProjectFolders::open(root)?;
        let settings = folders
            .iter()
            .filter_map(|(project, folder)| {
                let bytes = std::fs::read(folder.join(SETTINGS)).ok()?;
                Some((project.to_owned(), serde_json::from_slice(&bytes).ok()?))
            })
            .collect();
        Ok(Self { folders: Some(folders), settings, remote: None })
    }

    #[must_use]
    pub fn settings(&self, project: &Path) -> Settings {
        self.settings.get(project).cloned().unwrap_or_default()
    }

    #[must_use]
    pub fn enabled(&self, project: &Path) -> bool {
        self.settings.get(project).is_some_and(|settings| settings.enabled == Some(true))
    }

    /// `folder` is a folder in the project, or empty for the profile. Issues
    /// move along, unless the new folder has some already.
    pub fn configure(
        &mut self,
        project: &Path,
        enabled: Option<bool>,
        folder: Option<&Path>,
        by_user: bool,
    ) -> Result<(), String> {
        use crate::desktop_sync::Call;
        let call = || Call::IssueConfigure {
            project: project.to_owned(),
            enabled,
            folder: folder.map(Path::to_path_buf),
            by_user,
        };
        if let Some(result) = self.forward(call) {
            return result;
        }
        let mut settings = self.settings(project);
        settings.set_by_user.settings |= by_user;
        settings.enabled = enabled.or(settings.enabled);
        if let Some(folder) = folder {
            settings.folder = if folder.as_os_str().is_empty() {
                None
            } else {
                let folder = folder_in_project(project, folder)?;
                if !stays_inside(project, &project.join(&folder)) {
                    return Err("The issues folder must be inside the project.".into());
                }
                Some(folder)
            };
        }
        if settings.folder == self.settings(project).folder {
            return self.save_settings(project, settings);
        }
        let old = self.root(project);
        self.folders.as_mut().ok_or("There is no application profile.")?.ensure(project)?;
        let new = self.root_with(project, &settings)?;
        let moved = old.map_or(Ok(Vec::new()), |old| move_issues(&old, &new))?;
        self.save_settings(project, settings).inspect_err(|_| move_back(&moved))
    }

    fn save_settings(&mut self, project: &Path, settings: Settings) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&settings).map_err(|error| error.to_string())?;
        let profile = self.folders.as_mut().ok_or("There is no application profile.")?;
        write_file(&profile.ensure(project)?.join(SETTINGS), &bytes)?;
        self.settings.insert(project.to_owned(), settings);
        Ok(())
    }

    /// The folder with the issues, whether it exists or not.
    fn root(&self, project: &Path) -> Result<PathBuf, String> {
        self.root_with(project, &self.settings(project))
    }

    fn root_with(&self, project: &Path, settings: &Settings) -> Result<PathBuf, String> {
        if let Some(folder) = &settings.folder {
            let root = project.join(folder);
            return stays_inside(project, &root)
                .then_some(root)
                .ok_or_else(|| "The issues folder leads out of the project.".into());
        }
        let profile = self.folders.as_ref().ok_or("There is no application profile.")?;
        let folder = profile.find(project).ok_or("This project has no issues yet.")?;
        Ok(folder.join(FOLDER))
    }

    fn made_root(&mut self, project: &Path) -> Result<PathBuf, String> {
        self.folders.as_mut().ok_or("There is no application profile.")?.ensure(project)?;
        let root = self.root(project)?;
        if self.settings(project).folder.is_some() {
            std::fs::create_dir_all(&root)
                .map_err(|error| format!("{}: {error}", root.display()))?;
        } else {
            private_dir(&root)?;
        }
        Ok(root)
    }

    fn issue_folder(&self, project: &Path, id: u64) -> Result<PathBuf, String> {
        let folder = self.root(project)?.join(id.to_string());
        (id > 0 && is_folder(&folder))
            .then_some(folder)
            .ok_or_else(|| format!("There is no issue {id}."))
    }

    pub fn board(&self, project: &Path) -> Result<Board, String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::IssueBoard { project: project.to_owned() }) {
            return result;
        }
        // A project without a folder in the profile has no board of its own yet.
        let Ok(root) = self.root(project) else { return Ok(Board::default()) };
        let path = root.join(BOARD);
        if path.symlink_metadata().is_err() {
            return Ok(Board::default());
        }
        let read = || {
            let text = read_file(&path, MAX_TEXT as u64)?;
            let board = serde_json::from_str::<Board>(&text).map_err(|error| error.to_string())?;
            board.check().map(|()| board)
        };
        read().map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn list(&self, project: &Path, cache: &mut Cache) -> Result<Listing, String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::IssueList { project: project.to_owned() }) {
            return result;
        }
        let (board, root) = (self.board(project)?, self.root(project)?);
        let mut ids = numbers(&root);
        ids.truncate(MAX_ISSUES);
        cache.retain(|id, _| ids.binary_search(id).is_ok());
        let issues = ids
            .into_iter()
            .map(|id| {
                let path = root.join(id.to_string()).join(ISSUE);
                let (time, size) = path
                    .symlink_metadata()
                    .map_or((None, 0), |found| (found.modified().ok(), found.len()));
                if let Some((known, length, issue)) = cache.get(&id)
                    && (*known, *length) == (time, size)
                    // The name of a status can change its case in the board.
                    && board.status(&issue.status).is_ok_and(|name| name == issue.status)
                {
                    return issue.clone();
                }
                let issue = match read_file(&path, MAX_TEXT as u64 * 2) {
                    Ok(content) => File::parse(&content).issue(id, &board),
                    Err(error) => {
                        let mut issue = File::parse("").issue(id, &board);
                        issue.title = format!("Issue {id} cannot be read: {error}");
                        issue
                    }
                };
                cache.insert(id, (time, size, issue.clone()));
                issue
            })
            .collect();
        Ok(Listing { board, issues })
    }

    pub fn read(&self, project: &Path, id: u64) -> Result<Details, String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::IssueRead { project: project.to_owned(), id }) {
            return result;
        }
        let mut details = self.read_head(project, id)?;
        let replies = details.folder.join(REPLIES);
        let lines = match replies.symlink_metadata() {
            Ok(_) => read_file(&replies, MAX_REPLIES)
                .map_err(|error| format!("The replies cannot be read: {error}."))?,
            Err(_) => String::new(),
        };
        // A line that a crash cut short must not hide the others.
        details.entries = lines.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
        Ok(details)
    }

    pub(crate) fn read_head(&self, project: &Path, id: u64) -> Result<Details, String> {
        let board = self.board(project)?;
        let folder = self.issue_folder(project, id)?;
        let content = read_file(&folder.join(ISSUE), MAX_TEXT as u64 * 2)
            .map_err(|error| format!("Issue {id} cannot be read: {error}."))?;
        let file = File::parse(&content);
        Ok(Details {
            issue: file.issue(id, &board),
            text: file.text.strip_suffix('\n').unwrap_or(file.text).to_owned(),
            entries: Vec::new(),
            folder,
        })
    }

    pub fn create(&mut self, project: &Path, change: &Change) -> Result<Issue, String> {
        use crate::desktop_sync::Call;
        let call = || Call::IssueCreate { project: project.to_owned(), change: change.clone() };
        if let Some(result) = self.forward(call) {
            return result;
        }
        self.create_by(project, change, None)
    }

    pub(crate) fn create_by(
        &mut self,
        project: &Path,
        change: &Change,
        creator: Option<ThreadId>,
    ) -> Result<Issue, String> {
        check_line("The title", change.title.as_deref().unwrap_or_default(), MAX_TITLE)?;
        // Everything is checked before the folder exists.
        let mut file = File { fields: Vec::new(), text: "" };
        let root = self.made_root(project)?;
        let board = self.board(project)?;
        let first = board.statuses.first().map(|status| status.name.clone());
        let change = Change { status: change.status.clone().or(first), ..change.clone() };
        let text = apply(&mut file, &change, &board)?;
        let mut file = File { fields: file.fields, text: &text };
        let mut id = numbers(&root).last().map_or(1, |last| last + 1);
        let folder = loop {
            let folder = root.join(id.to_string());
            match std::fs::create_dir(&folder) {
                Ok(()) => break folder,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => id += 1,
                Err(error) => return Err(format!("{}: {error}", folder.display())),
            }
        };
        if let Some(creator) = creator {
            file.set_draft(project, id, creator);
        }
        let content = file.render();
        save_issue_files(&folder, &change.pictures)?;
        write_file(&folder.join(ISSUE), content.as_bytes())?;
        self.mark_issue(project, id, &change)?;
        Ok(File::parse(&content).issue(id, &board))
    }

    /// Changes an issue and records a move to another status.
    pub fn change(
        &mut self,
        project: &Path,
        id: u64,
        change: &Change,
        author: Option<&Author>,
    ) -> Result<Issue, String> {
        let board = self.board(project)?;
        let folder = self.issue_folder(project, id)?;
        let path = folder.join(ISSUE);
        let content = read_file(&path, MAX_TEXT as u64 * 2)
            .map_err(|error| format!("Issue {id} cannot be read: {error}."))?;
        let mut file = File::parse(&content);
        let before = file.issue(id, &board);
        if change.text.is_some()
            && let Some(was) = &change.text_was
            && was != file.text.strip_suffix('\n').unwrap_or(file.text)
        {
            return Err("The description changed on the disk. Copy your text and open the issue again.".into());
        }
        if file.get("title").is_none() {
            file.set("title", &before.title);
        }
        let text = apply(&mut file, change, &board)?;
        let mut file = File { fields: file.fields, text: &text };
        let mut rendered = file.render();
        if rendered != content && file.get(DRAFT).is_some() {
            file.set(DRAFT, "");
            rendered = file.render();
        }
        let after = File::parse(&rendered).issue(id, &board);
        save_issue_files(&folder, &change.pictures)?;
        if rendered != content {
            write_file(&path, rendered.as_bytes())?;
        }
        let moved = before.status != after.status;
        if moved || change.work.is_some() {
            let entry = Entry {
                at: now(),
                author: author.cloned(),
                work: change.work.clone(),
                from: moved.then_some(before.status),
                to: moved.then(|| after.status.clone()),
                ..Default::default()
            };
            append(&folder, &entry)?;
        }
        self.mark_issue(project, id, change)?;
        Ok(after)
    }

    fn mark_issue(&mut self, project: &Path, id: u64, change: &Change) -> Result<(), String> {
        let mut settings = self.settings(project);
        if change.by_user && change.executors.is_some() && settings.set_by_user.issues.insert(id) {
            self.save_settings(project, settings)?;
        }
        Ok(())
    }

    /// Whether the user chose who works on an issue or in a category. An own
    /// list of an issue would replace what the user chose for its category.
    #[must_use]
    pub fn user_chose_executors(
        &self,
        project: &Path,
        issue: Option<u64>,
        category: Option<&str>,
    ) -> bool {
        let chosen = self.settings(project).set_by_user;
        let own = issue.and_then(|id| self.read(project, id).ok()?.issue.category);
        issue.is_some_and(|id| chosen.issues.contains(&id))
            || own.as_deref().into_iter().chain(category).any(|name| {
                chosen.categories.iter().any(|known| same(known, name.trim()))
            })
    }

    /// Sets who works on the issues of a category. An empty list ends that.
    pub fn set_category_executors(
        &mut self,
        project: &Path,
        category: &str,
        list: Vec<Executor>,
        by_user: bool,
    ) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if self.remote.is_some() {
            let call = || Call::IssueSetCategoryExecutors {
                project: project.to_owned(),
                category: category.to_owned(),
                list,
                by_user,
            };
            return self.forward(call).unwrap_or_else(|| Err(String::new()));
        }
        let category = category.trim();
        check_line("A category", category, MAX_NAME)?;
        check_executors(&list)?;
        let root = self.made_root(project)?;
        let mut board = self.board(project)?;
        let known = board.executors.keys().chain(&board.categories);
        let name = known.into_iter().find(|known| same(known, category)).cloned();
        let name = name.unwrap_or_else(|| category.to_owned());
        if list.is_empty() {
            board.executors.remove(&name);
        } else {
            board.executors.insert(name.clone(), list);
        }
        write_board(&root, &board)?;
        let mut settings = self.settings(project);
        if by_user && settings.set_by_user.categories.insert(name) {
            self.save_settings(project, settings)?;
        }
        Ok(())
    }

    /// The categories, and how many issues, that name a role or group.
    pub fn uses(&self, project: &Path, name: &str) -> Result<(Vec<String>, usize), String> {
        if !self.root(project).is_ok_and(|root| is_folder(&root)) {
            return Ok(Default::default());
        }
        let Listing { board, issues } = self.list(project, &mut Cache::new())?;
        let names = |list: &[Executor]| list.iter().any(|entry| entry.name == name);
        let categories = board.executors.into_iter().filter(|(_, list)| names(list));
        let count = issues.iter().filter(|issue| names(&issue.executors)).count();
        Ok((categories.map(|(category, _)| category).collect(), count))
    }

    /// Lets categories and issues follow a role or group to its new name.
    pub fn rename_executor(&mut self, project: &Path, old: &str, new: &str) -> Result<(), String> {
        let (categories, issues) = self.uses(project, old)?;
        let rename = |list: &mut Vec<Executor>| {
            for entry in list.iter_mut().filter(|entry| entry.name == old) {
                entry.name = new.to_owned();
            }
        };
        let Listing { mut board, issues: all } = match (categories.len(), issues) {
            (0, 0) => return Ok(()),
            _ => self.list(project, &mut Cache::new())?,
        };
        if !categories.is_empty() {
            board.executors.values_mut().for_each(rename);
            write_board(&self.root(project)?, &board)?;
        }
        for mut issue in all {
            if issue.executors.iter().any(|entry| entry.name == old) {
                rename(&mut issue.executors);
                let change = Change { executors: Some(issue.executors), ..Default::default() };
                self.change(project, issue.id, &change, None)?;
            }
        }
        Ok(())
    }

    /// An agent can start a question. A reply from the user ends it.
    pub fn reply(
        &mut self,
        project: &Path,
        id: u64,
        entry: Entry,
        ask: bool,
    ) -> Result<(), String> {
        self.reply_with_files(project, id, entry, ask, &[])
    }

    pub(crate) fn reply_with_files(
        &mut self,
        project: &Path,
        id: u64,
        mut entry: Entry,
        ask: bool,
        files: &[(String, Vec<u8>)],
    ) -> Result<(), String> {
        if ask && self.board(project)?.mark.is_none() {
            return Err("The board has no mark for issues that wait for the user.".into());
        }
        if entry.text.trim().is_empty() || entry.text.len() > MAX_REPLY {
            return Err(format!("A reply has 1 byte to {} KB of text.", MAX_REPLY / 1024));
        }
        if let Some(hash) = &entry.commit {
            check_commit(hash)?;
            let git = || {
                let mut command = crate::git_diff::command(project);
                command.env("GIT_NO_REPLACE_OBJECTS", "1");
                command
            };
            let object = git().arg("rev-parse").arg(format!("--disambiguate={hash}")).output();
            let found = object
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok());
            let unique = found.as_deref().and_then(|output| {
                let mut lines = output.lines();
                let hash = lines.next()?;
                lines.next().is_none().then_some(hash)
            });
            let commit = unique.is_some_and(|hash| {
                git().args(["cat-file", "-t", hash]).output().is_ok_and(|output| {
                    output.status.success()
                        && std::str::from_utf8(&output.stdout).is_ok_and(|kind| kind.trim() == "commit")
                })
            });
            if !commit {
                return Err(format!("No commit with hash {hash} exists in this project."));
            }
        }
        entry.at = now();
        entry.ask = Some(ask);
        let folder = self.issue_folder(project, id)?;
        append_reply(&folder, &entry, files)?;
        let waiting = if ask { Some(true) } else { entry.author.is_none().then_some(false) };
        if let Some(waiting) = waiting {
            let change = Change { waiting: Some(waiting), ..Default::default() };
            self.change(project, id, &change, None)?;
        }
        Ok(())
    }

    /// Whether a chat was named as the one that works on an issue.
    #[must_use]
    pub fn works_on(&self, project: &Path, id: u64, chat: ThreadId) -> bool {
        self.read(project, id).is_ok_and(|details| {
            details.entries.iter().any(|entry| entry.work.as_ref().is_some_and(|work| work.chat == chat))
        })
    }

    /// Returns false if the issue is outside the creator's correction rights.
    pub(crate) fn correct_draft(
        &mut self,
        project: &Path,
        id: u64,
        creator: ThreadId,
        title: Option<&str>,
    ) -> Result<bool, String> {
        let folder = self.issue_folder(project, id)?;
        let path = folder.join(ISSUE);
        let content = read_file(&path, MAX_TEXT as u64 * 2)?;
        let mut file = File::parse(&content);
        let signature = file.get(DRAFT).unwrap_or_default().to_owned();
        file.set(DRAFT, "");
        let untouched = file.draft_signature(project, id, creator) == signature
            && !self.settings(project).set_by_user.issues.contains(&id)
            && std::fs::read_dir(&folder).is_ok_and(|mut entries| {
                entries.all(|entry| entry.is_ok_and(|entry| entry.file_name() == ISSUE))
            });
        if !untouched {
            return Ok(false);
        }
        if let Some(title) = title {
            check_line("The title", title, MAX_TITLE)?;
            file.set("title", title.trim());
            file.set_draft(project, id, creator);
            return write_file(&path, file.render().as_bytes()).map(|()| true);
        }
        // Never recursively delete an agent's issue. Another writer may have
        // added attachments since we checked the folder.
        std::fs::remove_file(&path).map_err(|error| error.to_string())?;
        if let Err(error) = std::fs::remove_dir(&folder) {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(mut restore) = options.open(&path) {
                restore.write_all(content.as_bytes()).map_err(|error| error.to_string())?;
            }
            return Err(format!("{}: {error}", folder.display()));
        }
        Ok(true)
    }

    /// Deletes an issue with its replies and pictures.
    pub fn remove(&mut self, project: &Path, id: u64) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::IssueRemove { project: project.to_owned(), id }) {
            return result;
        }
        let folder = self.issue_folder(project, id)?;
        std::fs::remove_dir_all(&folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
        // A later issue can get the same number.
        let mut settings = self.settings(project);
        if settings.set_by_user.issues.remove(&id) {
            self.save_settings(project, settings)?;
        }
        Ok(())
    }

    /// Replaces the board. A status with an earlier name takes its issues along.
    pub fn set_board(
        &mut self,
        project: &Path,
        mut board: Board,
        by_user: bool,
    ) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if self.remote.is_some() {
            let call = || Call::IssueSetBoard { project: project.to_owned(), board, by_user };
            return self.forward(call).unwrap_or_else(|| Err(String::new()));
        }
        for status in &mut board.statuses {
            status.name = status.name.trim().to_owned();
            status.rule = status.rule.trim().to_owned();
        }
        board.check()?;
        let root = self.made_root(project)?;
        let listing = self.list(project, &mut Cache::new())?;
        let known = &listing.board.other;
        if let Some(key) = board.other.iter().find(|(key, value)| known.get(*key) != Some(*value)) {
            return Err(format!("A board has no “{}”.", key.0));
        }
        board.other = known.clone();
        // What an agent read can be sent back, but this is not the way to
        // change what the user may have chosen.
        if !board.executors.is_empty() && board.executors != listing.board.executors {
            return Err("Use `af issue who --category NAME` to change the executors.".into());
        }
        board.executors = listing.board.executors.clone();
        let mut renamed = BTreeMap::new();
        for old in &listing.board.statuses {
            let named = |was: &Status| was.was.as_deref().is_some_and(|was| same(was, &old.name));
            let kept = |new: &Status| new.was.is_none() && same(&new.name, &old.name);
            let new = board.statuses.iter().find(|new| named(new) || kept(new));
            match new {
                Some(new) if new.name != old.name => {
                    renamed.insert(old.name.clone(), new.name.clone());
                }
                Some(_) => {}
                None => {
                    let left = listing.issues.iter().filter(|issue| issue.status == old.name);
                    match left.count() {
                        0 => {}
                        1 => return Err(format!("1 issue is in {}. Move it first.", old.name)),
                        left => {
                            return Err(format!("{left} issues are in {}. Move them first.", old.name));
                        }
                    }
                }
            }
        }
        for status in &mut board.statuses {
            status.was = None;
        }
        write_board(&root, &board)?;
        for issue in &listing.issues {
            let Some(name) = renamed.get(&issue.status) else { continue };
            let path = root.join(issue.id.to_string()).join(ISSUE);
            let content = read_file(&path, MAX_TEXT as u64 * 2)
                .map_err(|error| format!("Issue {} cannot be read: {error}.", issue.id))?;
            let mut file = File::parse(&content);
            file.set("status", name);
            write_file(&path, file.render().as_bytes())?;
        }
        let mut settings = self.settings(project);
        if by_user && !settings.set_by_user.board {
            settings.set_by_user.board = true;
            self.save_settings(project, settings)?;
        }
        Ok(())
    }
}

fn write_board(root: &Path, board: &Board) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(board).map_err(|error| error.to_string())?;
    write_file(&root.join(BOARD), &bytes)
}

/// Moves the issues and the board, and nothing else that is in the folder.
/// Returns the old and new paths.
fn move_issues(old: &Path, new: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let has_board = |root: &Path| root.join(BOARD).symlink_metadata().is_ok();
    let mut names = numbers(old).iter().map(u64::to_string).collect::<Vec<_>>();
    names.extend(has_board(old).then(|| BOARD.to_owned()));
    if names.is_empty() || has_board(new) || !numbers(new).is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(new).map_err(|error| format!("{}: {error}", new.display()))?;
    let mut moved = Vec::new();
    for name in names {
        let (from, to) = (old.join(&name), new.join(&name));
        if let Err(error) = std::fs::rename(&from, &to) {
            move_back(&moved);
            return Err(format!("The issues cannot be moved to {}: {error}", new.display()));
        }
        moved.push((from, to));
    }
    Ok(moved)
}

fn move_back(moved: &[(PathBuf, PathBuf)]) {
    for (from, to) in moved {
        if let Err(error) = std::fs::rename(to, from) {
            eprintln!("[issues] {}: {error}", to.display());
        }
    }
}

/// Puts a change into the settings of a file and returns its text.
fn apply(file: &mut File, change: &Change, board: &Board) -> Result<String, String> {
    if let Some(title) = &change.title {
        check_line("The title", title, MAX_TITLE)?;
        file.set("title", title.trim());
    }
    if let Some(status) = &change.status {
        file.set("status", board.status(status)?);
    }
    if let Some(category) = change.category.as_deref().map(str::trim) {
        if !category.is_empty() {
            check_line("A category", category, MAX_NAME)?;
        }
        let known = board.categories.iter().find(|known| same(known, category));
        file.set("category", known.map_or(category, String::as_str));
    }
    if let Some(waiting) = change.waiting {
        file.set("waiting", if waiting { "true" } else { "" });
    }
    if let Some(executors) = &change.executors {
        check_executors(executors)?;
        file.set_executors(executors);
    }
    let Some(text) = &change.text else { return Ok(file.text.to_owned()) };
    if text.len() > MAX_TEXT {
        return Err(format!("The description is larger than {} KB.", MAX_TEXT / 1024));
    }
    Ok(if text.is_empty() { String::new() } else { format!("{text}\n") })
}

fn save_issue_files(folder: &Path, pictures: &[(String, Vec<u8>)]) -> Result<(), String> {
    let files = folder.join(FILES);
    if !pictures.is_empty() && files.symlink_metadata().is_ok() && !is_folder(&files) {
        return Err(format!("{} is not a folder.", files.display()));
    }
    pictures.iter().try_for_each(|(name, bytes)| write_file(&files.join(name), bytes))
}

fn append_reply(folder: &Path, entry: &Entry, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    if files.is_empty() {
        return append(folder, entry);
    }
    let directory = folder.join(FILES);
    if directory.symlink_metadata().is_ok() && !is_folder(&directory) {
        return Err(format!("{} is not a folder.", directory.display()));
    }
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let mut created = Vec::new();
    let result = (|| {
        for (name, bytes) in files {
            let path = directory.join(name);
            let write = || {
                let mut file = tempfile::NamedTempFile::new_in(&directory)?;
                file.write_all(bytes)?;
                file.persist_noclobber(&path).map_err(|error| error.error)?;
                Ok::<_, std::io::Error>(())
            };
            write().map_err(|error| format!("{}: {error}", path.display()))?;
            created.push(path);
        }
        append(folder, entry)
    })();
    if result.is_err() {
        for path in created {
            let _ = std::fs::remove_file(path);
        }
    }
    result
}

fn append(folder: &Path, entry: &Entry) -> Result<(), String> {
    let path = folder.join(REPLIES);
    if path.symlink_metadata().is_ok() && !is_file(&path) {
        return Err(format!("{} is not a plain file.", path.display()));
    }
    let mut line = serde_json::to_vec(entry).map_err(|error| error.to_string())?;
    line.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(&line))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// A Markdown link in a description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Where the link is in the text.
    pub range: std::ops::Range<usize>,
    pub label: String,
    pub path: PathBuf,
}

/// The links to local files. A relative one starts at the project, and
/// `files/` is the folder of pictures of the issue.
#[must_use]
pub fn file_links(text: &str) -> Vec<Link> {
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(middle) = text[from..].find("](").map(|found| from + found) {
        from = middle + 2;
        let line = text[..middle].rfind('\n').map_or(0, |end| end + 1);
        let after = &text[from..];
        let after = &after[..after.find('\n').unwrap_or(after.len())];
        let Some(open) = text[line..middle].rfind('[').map(|open| line + open) else { continue };
        let (target, end) = match after.strip_prefix('<') {
            Some(rest) => match rest.find(">)") {
                Some(end) => (rest[..end].to_owned(), from + end + 3),
                None => continue,
            },
            None => match after.find(')') {
                Some(end) => (after[..end].to_owned(), from + end + 1),
                None => continue,
            },
        };
        if target.is_empty() || target.contains("://") || target.starts_with(['#', '?']) {
            continue;
        }
        let start = if text[line..open].ends_with('!') { open - 1 } else { open };
        links.push(Link {
            range: start..end,
            label: text[open + 1..middle].to_owned(),
            path: target.into(),
        });
        from = end;
    }
    links
}

/// The link text for a file. The label comes from the name of the file.
#[must_use]
pub fn link_to(path: &Path, project: &Path, picture: bool) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let label = name.replace(['[', ']', '\n'], "_");
    let label = if picture { label.trim_end_matches(".png") } else { &label };
    let shown = match path.strip_prefix(project) {
        // A bare `files/` link identifies an attachment stored with the issue.
        Ok(relative) if relative.starts_with(FILES) => format!("./{}", relative.display()),
        Ok(relative) => relative.display().to_string(),
        Err(_) => path.display().to_string(),
    };
    // Markdown and a Linux server read only forward slashes.
    let shown = if cfg!(windows) { shown.replace('\\', "/") } else { shown };
    let bracket = shown.contains(|c: char| c.is_whitespace() || "()<>".contains(c));
    let target = if bracket { format!("<{shown}>") } else { shown };
    format!("{}[{label}]({target})", if picture { "!" } else { "" })
}

/// The file that a link of an issue means.
#[must_use]
pub fn link_target(path: &Path, project: &Path, issue: Option<&Path>) -> PathBuf {
    match issue {
        Some(issue) if path.starts_with(FILES) => crate::server_files::join(issue, path),
        _ => crate::server_files::join(project, path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        _directory: tempfile::TempDir,
        project: PathBuf,
        profile: PathBuf,
        store: IssueStore,
    }

    fn place() -> Place {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let (project, profile) = (root.join("app"), root.join("p"));
        std::fs::create_dir(&project).unwrap();
        let mut store = IssueStore::open(&profile).unwrap();
        store.configure(&project, Some(true), None, false).unwrap();
        Place { _directory: directory, project, profile, store }
    }

    fn issue(title: &str, text: &str) -> Change {
        Change { title: Some(title.into()), text: Some(text.into()), ..Default::default() }
    }

    fn to(status: &str) -> Change {
        Change { status: Some(status.into()), ..Default::default() }
    }

    fn titles(place: &Place) -> Vec<(u64, String, String)> {
        let listing = place.store.list(&place.project, &mut Cache::new()).unwrap();
        listing.issues.into_iter().map(|issue| (issue.id, issue.status, issue.title)).collect()
    }

    #[test]
    fn an_issue_gets_the_first_status_and_moves_leave_the_text_alone() {
        let mut place = place();
        let text = "  First line: with `code`\n---\nstatus: Done\n\n[a](b.rs) ";
        let made = place.store.create(&place.project, &issue("Fix: \"this\"", text)).unwrap();
        assert_eq!((made.id, made.status.as_str()), (1, "To do"));
        assert_eq!(made.title, "Fix: \"this\"");

        let path = place.profile.join("app/issues/1/issue.md");
        let body = |path: &Path| {
            let content = std::fs::read_to_string(path).unwrap();
            content.split_once("\n---\n").unwrap().1.to_owned()
        };
        let before = body(&path);
        let author = Author { chat: ThreadId::new(7), title: "Lead".into() };
        let moved = place
            .store
            .change(&place.project, 1, &to("in PROGRESS"), Some(&author))
            .unwrap();
        assert_eq!(moved.status, "In progress");
        assert_eq!(body(&path), before);

        let details = place.store.read(&place.project, 1).unwrap();
        assert_eq!(details.text, text);
        let entry = &details.entries[0];
        assert_eq!(entry.author.as_ref(), Some(&author));
        assert_eq!(entry.from.as_deref(), Some("To do"));
        assert_eq!(entry.to.as_deref(), Some("In progress"));
        assert!(!place.store.works_on(&place.project, 1, ThreadId::new(8)));
        let work = Author { chat: ThreadId::new(8), title: "Developer".into() };
        let given = Change { work: Some(work), ..Default::default() };
        place.store.change(&place.project, 1, &given, Some(&author)).unwrap();
        assert!(place.store.works_on(&place.project, 1, ThreadId::new(8)));
        assert!(!place.store.works_on(&place.project, 1, author.chat));
        assert!(place.store.change(&place.project, 1, &to("Elsewhere"), None).is_err());
        assert!(place.store.change(&place.project, 2, &to("Done"), None).is_err());
    }

    #[test]
    fn saving_an_old_description_does_not_overwrite_a_newer_one() {
        let mut place = place();
        place.store.create(&place.project, &issue("One", "old")).unwrap();
        let path = place.profile.join("app/issues/1/issue.md");
        std::fs::write(&path, "---\ntitle: One\nowner: me\n---\nby hand\n").unwrap();
        let mut change = Change { text: Some("new".into()), text_was: Some("old".into()), ..Default::default() };
        assert!(place.store.change(&place.project, 1, &change, None).is_err());
        change.text_was = Some("by hand".into());
        place.store.change(&place.project, 1, &change, None).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "---\ntitle: One\nowner: me\n---\nnew\n");
    }

    #[test]
    fn files_written_by_hand_are_shown_as_well_as_possible() {
        let place = place();
        let root = place.profile.join("app/issues");
        for (id, content) in [
            ("3", "# A heading\n\ntext"),
            ("4", "---\ntitle: Four\nstatus: Waiting\n---\n"),
            ("007", "not a number of an issue"),
        ] {
            std::fs::create_dir_all(root.join(id)).unwrap();
            std::fs::write(root.join(id).join(ISSUE), content).unwrap();
        }
        std::fs::create_dir(root.join("5")).unwrap();
        let found = titles(&place);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0], (3, "To do".into(), "A heading".into()));
        assert_eq!(found[1], (4, "Waiting".into(), "Four".into()));
        assert!(found[2].2.contains("cannot be read"), "{}", found[2].2);
    }

    #[test]
    fn the_list_follows_changes_with_a_cache() {
        let mut place = place();
        place.store.create(&place.project, &issue("One", "")).unwrap();
        let mut cache = Cache::new();
        assert_eq!(place.store.list(&place.project, &mut cache).unwrap().issues.len(), 1);
        place.store.change(&place.project, 1, &issue("Another title", ""), None).unwrap();
        place.store.create(&place.project, &issue("Two", "")).unwrap();
        let listing = place.store.list(&place.project, &mut cache).unwrap();
        assert_eq!(listing.issues[0].title, "Another title");
        place.store.remove(&place.project, 1).unwrap();
        assert_eq!(place.store.list(&place.project, &mut cache).unwrap().issues[0].id, 2);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_renamed_status_takes_its_issues_and_a_used_one_stays() {
        let mut place = place();
        for status in ["Test", "Done"] {
            let change = Change { status: Some(status.into()), ..issue(status, "") };
            place.store.create(&place.project, &change).unwrap();
        }
        let status = |name: &str, was: Option<&str>| Status {
            name: name.into(),
            was: was.map(Into::into),
            ..Default::default()
        };
        // Two statuses can swap their names.
        let statuses = vec![status("Done", Some("Test")), status("Test", Some("Done"))];
        let board = Board { statuses, categories: vec!["Parser".into()], mark: None, ..Default::default() };
        place.store.set_board(&place.project, board.clone(), false).unwrap();
        let found = titles(&place);
        assert_eq!((found[0].1.as_str(), found[1].1.as_str()), ("Done", "Test"));
        assert_eq!(place.store.board(&place.project).unwrap().statuses[0].was, None);

        let one = Board { statuses: vec![status("Done", None)], ..board.clone() };
        let error = place.store.set_board(&place.project, one, true).unwrap_err();
        assert_eq!(error, "1 issue is in Test. Move it first.");
        let twice = Board { statuses: vec![status("Done", None), status("done", None)], ..board };
        assert!(place.store.set_board(&place.project, twice, false).is_err());
    }

    #[test]
    fn the_folder_can_be_in_the_project_but_not_outside() {
        let mut place = place();
        let mut choose = |folder: &str| {
            place.store.configure(&place.project, None, Some(Path::new(folder)), true)
        };
        for folder in ["..", "../other", "/tmp", ".", ".git/issues", "docs/../../x"] {
            assert!(choose(folder).is_err(), "{folder}");
        }
        choose("docs/issues").unwrap();
        place.store.create(&place.project, &issue("One", "")).unwrap();
        assert!(place.project.join("docs/issues/1/issue.md").is_file());

        // The choice is in the profile and survives a restart.
        let store = IssueStore::open(&place.profile).unwrap();
        assert!(store.enabled(&place.project));
        assert_eq!(
            store.settings(&place.project).set_by_user,
            ByUser { settings: true, ..Default::default() }
        );
        assert_eq!(store.settings(&place.project).folder.unwrap(), Path::new("docs/issues"));
    }

    #[test]
    fn what_a_later_version_adds_to_the_files_stays() {
        let mut place = place();
        place.store.create(&place.project, &issue("One", "text")).unwrap();
        let root = place.profile.join("app/issues");
        let list = "# who asked\nwatchers:\n  - group: pair\n    when: \"it: touches the UI\"\n- role: dev\n";
        let content = format!("---\ntitle: One\n{list}status: To do\n---\ntext\n");
        std::fs::write(root.join("1").join(ISSUE), &content).unwrap();
        place.store.change(&place.project, 1, &to("Done"), None).unwrap();
        let saved = std::fs::read_to_string(root.join("1").join(ISSUE)).unwrap();
        assert_eq!(saved, content.replace("To do", "Done"));

        let mut newer = serde_json::to_value(Board::default()).unwrap();
        newer["watchers"] = serde_json::json!({ "Parser": [{ "role": "dev" }] });
        std::fs::write(root.join(BOARD), newer.to_string()).unwrap();
        let board = Board { categories: vec!["Parser".into()], ..Default::default() };
        place.store.set_board(&place.project, board.clone(), false).unwrap();
        let saved = place.store.board(&place.project).unwrap();
        assert_eq!(saved.other["watchers"], newer["watchers"]);
        // What an agent read can be sent back, and a typo is still an error.
        place.store.set_board(&place.project, saved, false).unwrap();
        let other = [("colour".to_owned(), true.into())].into();
        assert!(place.store.set_board(&place.project, Board { other, ..board }, false).is_err());
    }

    fn who(name: &str, when: Option<&str>) -> Executor {
        Executor { name: name.into(), when: when.map(Into::into) }
    }

    #[test]
    fn executors_are_a_yaml_list_that_people_can_write_too() {
        let mut place = place();
        let list = vec![who("pair", None), who("developer", Some("Only \"texts\": or docs # change"))];
        let change = Change { executors: Some(list.clone()), ..issue("One", "text") };
        place.store.create(&place.project, &change).unwrap();
        let path = place.profile.join("app/issues/1/issue.md");
        let content = std::fs::read_to_string(&path).unwrap();
        let yaml = "executors:\n  - pair\n  - developer: \"Only \\\"texts\\\": or docs # change\"\n---\n";
        assert!(content.contains(yaml), "{content}");
        let read = |place: &Place| place.store.read(&place.project, 1).unwrap().issue.executors;
        assert_eq!(read(&place), list);

        for (hand, wanted) in [
            ("executors: [pair, tester]\n", vec![who("pair", None), who("tester", None)]),
            ("executors: pair\n", vec![who("pair", None)]),
            (
                "executors:\n# the usual\n- pair # both\n- 'dev': only docs\n-\n",
                vec![who("pair", None), who("dev", Some("only docs"))],
            ),
            ("executors:\n", Vec::new()),
        ] {
            let content = format!("---\ntitle: One\n{hand}status: Done\n---\ntext\n");
            std::fs::write(&path, &content).unwrap();
            assert_eq!(read(&place), wanted, "{hand}");
            // Another change leaves the lines alone.
            place.store.change(&place.project, 1, &to("Test"), None).unwrap();
            let saved = std::fs::read_to_string(&path).unwrap();
            assert_eq!(saved, content.replace("Done", "Test"));
        }
        let set = |list| Change { executors: Some(list), ..Default::default() };
        place.store.change(&place.project, 1, &set(list), None).unwrap();
        place.store.change(&place.project, 1, &set(Vec::new()), None).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "---\ntitle: One\nstatus: Test\n---\ntext\n");
        for bad in [who("", None), who("a: b", None), who("a", Some("two\nlines")), who("a", Some(" "))] {
            assert!(place.store.change(&place.project, 1, &set(vec![bad]), None).is_err());
        }
    }

    #[test]
    fn an_issue_without_executors_takes_those_of_its_category() {
        let mut place = place();
        for title in ["One", "Two"] {
            let change = Change { category: Some("Editor".into()), ..issue(title, "") };
            place.store.create(&place.project, &change).unwrap();
        }
        let own = Change { executors: Some(vec![who("tester", None)]), by_user: true, ..Default::default() };
        place.store.change(&place.project, 2, &own, None).unwrap();
        let (store, project) = (&mut place.store, &place.project);
        store.set_category_executors(project, "Editor", vec![who("pair", None)], false).unwrap();
        // The case of a category does not make it another one.
        store.set_category_executors(project, "editor", vec![who("dev", None)], false).unwrap();
        let listing = store.list(project, &mut Cache::new()).unwrap();
        assert_eq!(listing.board.executors.len(), 1);
        assert_eq!(listing.board.who(&listing.issues[0]), (Some("Editor"), &[who("dev", None)][..]));
        assert_eq!(listing.board.who(&listing.issues[1]), (None, &[who("tester", None)][..]));

        assert!(!store.user_chose_executors(project, Some(1), None));
        assert!(store.user_chose_executors(project, Some(2), None));
        store.set_category_executors(project, "Editor", vec![who("dev", None)], true).unwrap();
        assert!(store.user_chose_executors(project, Some(1), None), "its category");
        assert!(store.user_chose_executors(project, None, Some("EDITOR")));

        // The statuses can change without the executors, which have their own way.
        store.set_board(project, Board::default(), false).unwrap();
        let mut board = store.board(project).unwrap();
        assert_eq!(board.executors_of("editor").unwrap().1, [who("dev", None)]);
        store.set_board(project, board.clone(), false).unwrap();
        board.executors.insert("Editor".into(), vec![who("tester", None)]);
        assert!(store.set_board(project, board, false).is_err());

        assert_eq!(store.uses(project, "dev").unwrap(), (vec!["Editor".to_owned()], 0));
        store.rename_executor(project, "dev", "developer").unwrap();
        store.rename_executor(project, "tester", "qa").unwrap();
        let listing = store.list(project, &mut Cache::new()).unwrap();
        assert_eq!(listing.board.who(&listing.issues[0]).1, [who("developer", None)]);
        assert_eq!(listing.issues[1].executors, [who("qa", None)]);

        store.remove(project, 2).unwrap();
        store.create(project, &issue("Two again", "")).unwrap();
        assert!(!store.user_chose_executors(project, Some(2), None), "a new issue 2");
        store.set_category_executors(project, "Editor", Vec::new(), false).unwrap();
        assert!(store.board(project).unwrap().executors.is_empty());
    }

    #[test]
    fn issues_move_with_their_folder_and_nothing_else_does() {
        let mut place = place();
        place.store.create(&place.project, &issue("One", "text")).unwrap();
        place.store.set_board(&place.project, Board::default(), false).unwrap();
        let mut choose = |folder: &str| {
            place.store.configure(&place.project, None, Some(Path::new(folder)), true).unwrap();
        };
        choose("docs");
        std::fs::write(place.project.join("docs/guide.md"), "not an issue").unwrap();
        choose("docs/issues");
        assert!(place.project.join("docs/issues/board.json").is_file());
        assert!(place.project.join("docs/guide.md").is_file());
        // A folder with issues of its own is taken as it is.
        std::fs::create_dir_all(place.project.join("cloned/7")).unwrap();
        choose("cloned");
        assert!(place.project.join("docs/issues/1/issue.md").is_file());
        choose("docs/issues");
        choose("");
        assert_eq!(titles(&place)[0].2, "One");
        assert!(!place.project.join("docs/issues/1").exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_in_a_repository_are_not_followed() {
        use std::os::unix::fs::symlink;
        let mut place = place();
        let secret = place.profile.join("secret");
        std::fs::create_dir(&secret).unwrap();
        std::fs::write(secret.join(ISSUE), "secret").unwrap();
        symlink(&secret, place.project.join("out")).unwrap();
        assert!(place.store.configure(&place.project, None, Some(Path::new("out")), true).is_err());

        place.store.configure(&place.project, None, Some(Path::new("issues")), true).unwrap();
        let root = place.project.join("issues");
        std::fs::create_dir_all(root.join("2")).unwrap();
        symlink(&secret, root.join("1")).unwrap();
        symlink(secret.join(ISSUE), root.join("2").join(ISSUE)).unwrap();
        assert!(place.store.read(&place.project, 1).is_err());
        assert!(place.store.read(&place.project, 2).is_err());
        assert!(titles(&place).iter().all(|(_, _, title)| !title.contains("secret")));

        // A link that appears after the choice.
        std::fs::remove_dir_all(&root).unwrap();
        symlink(&secret, &root).unwrap();
        assert!(place.store.create(&place.project, &issue("One", "")).is_err());
    }

    #[test]
    fn replies_are_added_and_a_broken_line_hides_no_other() {
        let mut place = place();
        place.store.create(&place.project, &issue("One", "")).unwrap();
        let reply = |text: &str, commit: Option<&str>| Entry {
            text: text.into(),
            commit: commit.map(Into::into),
            ..Default::default()
        };
        place.store.reply(&place.project, 1, reply("first", None), false).unwrap();
        append(&place.profile.join("app/issues/1"), &Entry::default()).unwrap();
        let path = place.profile.join("app/issues/1").join(REPLIES);
        let mut content = std::fs::read_to_string(&path).unwrap();
        content.push_str("{\"at\": 1, \"te\n");
        std::fs::write(&path, content).unwrap();
        place.store.reply(&place.project, 1, reply("second", None), false).unwrap();
        let entries = place.store.read(&place.project, 1).unwrap().entries;
        assert_eq!(entries.last().unwrap().text, "second");
        assert_eq!(entries[0].text, "first");
        assert!(place.store.reply(&place.project, 1, reply("x", Some("--output=x")), false).is_err());
        assert!(place.store.reply(&place.project, 1, reply(" ", None), false).is_err());

        // A question marks the issue until the next reply.
        let waiting = |place: &Place| place.store.read(&place.project, 1).unwrap().issue.waiting;
        place.store.reply(&place.project, 1, reply("Which one?", None), true).unwrap();
        assert!(waiting(&place));
        place.store.reply(&place.project, 1, reply("The first.", None), false).unwrap();
        assert!(!waiting(&place));
        let board = Board { mark: None, ..Default::default() };
        place.store.set_board(&place.project, board, false).unwrap();
        assert!(place.store.reply(&place.project, 1, reply("And now?", None), true).is_err());
    }

    #[test]
    fn links_round_trip_and_web_links_are_not_files() {
        let project = Path::new("/work/app");
        let paths = ["/work/app/src/a.rs", "/else/My notes (1).md", "/work/app/files/example.png"];
        let mut text = String::from("See [site](https://example.org) and [x] (y)\n");
        for path in paths {
            text.push_str(&link_to(Path::new(path), project, false));
            text.push(' ');
        }
        text.push_str(&link_to(Path::new("files/image-1.png"), project, true));
        let links = file_links(&text);
        assert_eq!(links.len(), 4, "{text}");
        assert_eq!(&text[links[0].range.clone()], "[a.rs](src/a.rs)");
        assert_eq!(&text[links[2].range.clone()], "[example.png](./files/example.png)");
        assert_eq!(&text[links[3].range.clone()], "![image-1](files/image-1.png)");
        let issue = Path::new("/p/issues/1");
        let targets = links.iter().map(|link| link_target(&link.path, project, Some(issue)));
        assert_eq!(
            targets.collect::<Vec<_>>(),
            [paths[0].into(), paths[1].into(), paths[2].into(), issue.join("files/image-1.png")]
        );
    }
}
