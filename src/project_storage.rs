//! Roles, groups of roles and notes of a project for the subagents that work
//! in it.
//!
//! They live in the project folder of the profile. If the user allows it, a
//! `.akerflux` folder in the project adds to them and comes first. A repository
//! can come from anybody, so each of its files is used only while its text is
//! the one that the user approved. The permission and the approvals are in the
//! profile. Nothing here is run, and nothing here can grant access.

use crate::aliases::is_hidden;
use crate::project_folders::{ProjectFolders, write_file};
use crate::skills::{Skill, SkillsSettings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The folder in a project, and what the user calls it.
pub const FOLDER: &str = ".akerflux";
const APPROVALS: &str = "shared.json";
const NOTES: &str = "notes.md";
const MAX_FILE: usize = 64 * 1024;
const MAX_FILES: usize = 100;
const MAX_NAME: usize = 32;
const MAX_MEMBERS: usize = 10;
/// Entries in the model list of a role or group.
pub const MAX_SETUPS: usize = 10;
const MAX_NOTE: usize = 300;
const MAX_NOTES: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Profile,
    Project,
}

impl Origin {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Project => FOLDER,
        }
    }
}

/// A connector with an optional model and effort, one entry of the list of a
/// role or group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSetup {
    /// A connector ID, or a name that means the same on every machine.
    pub connector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl ModelSetup {
    /// `connector, model, effort`, as the files and the CLI write it.
    #[must_use]
    pub fn line(&self) -> String {
        match (&self.model, &self.effort) {
            (None, None) => self.connector.clone(),
            (Some(model), None) => format!("{}, {model}", self.connector),
            (model, Some(effort)) => {
                format!("{}, {}, {effort}", self.connector, model.as_deref().unwrap_or(""))
            }
        }
    }

    /// Reads `connector, model, effort`. Model and effort may be left out
    /// or empty.
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts = text.split(',').map(str::trim).collect::<Vec<_>>();
        if parts.len() > 3 {
            return Err(format!("`{text}` has more than a connector, a model and an effort"));
        }
        let part = |index: usize| {
            parts.get(index).filter(|part| !part.is_empty()).map(|part| (*part).to_owned())
        };
        let setup = Self {
            connector: part(0).ok_or_else(|| format!("`{text}` names no connector"))?,
            model: part(1),
            effort: part(2),
        };
        setup.check()?;
        Ok(setup)
    }

    fn check(&self) -> Result<(), String> {
        let parts = [("The connector", Some(&self.connector)), ("The model", self.model.as_ref()), ("The effort", self.effort.as_ref())];
        for (what, value) in parts {
            if let Some(value) = value {
                check_line(what, value, 200)?;
                if value.contains(',') {
                    return Err(format!("{what} must not contain a comma."));
                }
            }
        }
        Ok(())
    }
}

/// The models of a list in order, `codex, gpt-5, high → opencode, …`.
#[must_use]
pub fn setups_line(setups: &[ModelSetup]) -> String {
    setups.iter().map(ModelSetup::line).collect::<Vec<_>>().join(" → ")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RoleJson")]
pub struct Role {
    pub name: String,
    /// The models in priority order: the first available one is used, the
    /// others are fallbacks. Empty means the models of its group.
    #[serde(default)]
    pub setups: Vec<ModelSetup>,
    pub rules: String,
    pub origin: Origin,
}

/// A role as JSON, also from servers and windows from before model lists,
/// which send one `connector`, `model` and `effort` instead of `setups`.
#[derive(Deserialize)]
struct RoleJson {
    name: String,
    setups: Option<Vec<ModelSetup>>,
    #[serde(default)]
    connector: String,
    model: Option<String>,
    effort: Option<String>,
    rules: String,
    origin: Origin,
}

impl From<RoleJson> for Role {
    fn from(json: RoleJson) -> Self {
        let RoleJson { name, setups, connector, model, effort, rules, origin } = json;
        let setups = match setups {
            Some(setups) => setups,
            None if connector.trim().is_empty() => Vec::new(),
            None => vec![ModelSetup { connector, model, effort }],
        };
        Self { name, setups, rules, origin }
    }
}

impl Role {
    #[must_use]
    pub fn setup(&self) -> String {
        if self.setups.is_empty() {
            return "models of its group".into();
        }
        setups_line(&self.setups)
    }
}

/// Roles that work on something together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    /// A role can be there twice, for two subagents.
    pub roles: Vec<String>,
    /// The models for its roles that have none of their own.
    #[serde(default)]
    pub setups: Vec<ModelSetup>,
    /// How they work together.
    pub text: String,
    pub origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    InUse,
    New,
    Changed,
    Unusable,
}

/// One file of the `.akerflux` folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFile {
    /// The path below `.akerflux`.
    pub file: String,
    pub review: Review,
    pub text: String,
    pub hash: String,
    /// Why it cannot be used.
    pub problem: Option<String>,
}

/// What a project has at the moment.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Contents {
    pub roles: Vec<Role>,
    pub groups: Vec<Group>,
    /// The roles and groups that the user saved in the settings.
    pub by_user: BTreeSet<String>,
    pub notes: Vec<Note>,
    pub docs: Vec<PathBuf>,
    pub skills: Vec<Skill>,
    /// Whether the user allows the `.akerflux` folder.
    pub allowed: bool,
    pub files: Vec<SharedFile>,
    /// The user's choice for the main checkout. Worktree agents get read-only
    /// access by default.
    pub main_writable: Option<bool>,
}

impl Contents {
    pub fn main_checkout_read_only(&self) -> bool {
        self.main_writable != Some(true)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Approvals {
    allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    main_writable: Option<bool>,
    /// The roles and groups that the user saved in the settings.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    by_user: BTreeSet<String>,
    /// The SHA-256 of the approved text, by file.
    #[serde(default)]
    approved: BTreeMap<String, String>,
}

enum Parsed {
    Role(Role),
    Group(Group),
    Notes(Vec<String>),
    Skill(Skill),
    Doc,
}

pub fn check_role_name(name: &str) -> Result<(), String> {
    let valid = |character: char| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || "-_".contains(character)
    };
    if name.len() > MAX_NAME
        || !name.starts_with(|first: char| first.is_ascii_lowercase())
        || !name.chars().all(valid)
    {
        return Err(format!(
            "The name of a role or group has up to {MAX_NAME} lowercase letters, digits, hyphens or underscores and starts with a letter."
        ));
    }
    Ok(())
}

fn check_line(what: &str, text: &str, limit: usize) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > limit || text.chars().any(is_hidden) {
        return Err(format!(
            "{what} must be one line of up to {limit} bytes without hidden characters."
        ));
    }
    Ok(())
}

fn check_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_FILE {
        return Err(format!("the text is larger than {} KB", MAX_FILE / 1024));
    }
    if text.chars().any(|character| is_hidden(character) && !"\n\r\t".contains(character)) {
        return Err("the text has hidden characters".into());
    }
    Ok(())
}

/// A setting between the two `---` lines: one line, or a list of `- item`
/// lines under a `key:` line.
enum Field<'a> {
    Line(&'a str),
    List(Vec<&'a str>),
}

struct Fields<'a>(BTreeMap<&'a str, Field<'a>>);

impl<'a> Fields<'a> {
    fn unknown(&self, known: &[&str]) -> Option<&&'a str> {
        self.0.keys().find(|key| !known.contains(key))
    }

    fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    fn line(&self, key: &str) -> Option<String> {
        match self.0.get(key)? {
            Field::Line(value) if !value.is_empty() => Some((*value).to_owned()),
            _ => None,
        }
    }

    fn list(&self, key: &str) -> Vec<&'a str> {
        match self.0.get(key) {
            Some(Field::List(items)) => items.clone(),
            Some(Field::Line(value)) if !value.is_empty() => vec![value],
            _ => Vec::new(),
        }
    }
}

fn unquote(value: &str) -> &str {
    let quoted = ['"', '\''].iter().find_map(|quote| value.strip_prefix(*quote).and_then(|value| value.strip_suffix(*quote)));
    quoted.unwrap_or(value)
}

/// Splits a file into the settings between two `---` and the rest.
fn front_matter(text: &str) -> Result<(Fields<'_>, &str), String> {
    let broken = || "it must start with settings between two --- lines".to_owned();
    let rest = text.trim_start().strip_prefix("---").ok_or_else(broken)?;
    let (head, body) = rest.split_once("\n---").ok_or_else(broken)?;
    let mut fields = BTreeMap::new();
    let mut list: Option<&str> = None;
    for line in head.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(item) = line.strip_prefix('-').filter(|item| item.is_empty() || item.starts_with(' ')) {
            let key = list.ok_or_else(|| format!("`{line}` belongs to no list"))?;
            if let Some(Field::List(items)) = fields.get_mut(key) {
                items.push(unquote(item.trim()));
            }
            continue;
        }
        let (key, value) =
            line.split_once(':').ok_or_else(|| format!("`{line}` is not a `name: value` line"))?;
        let (key, value) = (key.trim(), value.trim());
        if value.is_empty() {
            fields.insert(key, Field::List(Vec::new()));
            list = Some(key);
        } else {
            fields.insert(key, Field::Line(unquote(value)));
            list = None;
        }
    }
    Ok((Fields(fields), body.split_once('\n').map_or("", |(_, body)| body).trim()))
}

fn parse_setups(items: &[&str]) -> Result<Vec<ModelSetup>, String> {
    items.iter().map(|item| ModelSetup::parse(item)).collect()
}

fn check_setups(setups: &[ModelSetup]) -> Result<(), String> {
    if setups.len() > MAX_SETUPS {
        return Err(format!("A list has up to {MAX_SETUPS} models."));
    }
    setups.iter().try_for_each(ModelSetup::check)
}

/// The `models:` list, one `connector, model, effort` line each.
fn setups_text(setups: &[ModelSetup]) -> String {
    if setups.is_empty() {
        return String::new();
    }
    let items = setups.iter().map(|setup| format!("  - {}\n", setup.line())).collect::<String>();
    format!("models:\n{items}")
}

fn parse_role(name: &str, text: &str, origin: Origin) -> Result<Role, String> {
    check_role_name(name)?;
    let (fields, rules) = front_matter(text)?;
    if let Some(key) = fields.unknown(&["connector", "model", "effort", "models"]) {
        return Err(format!("a role has no setting `{key}`"));
    }
    let single = ["connector", "model", "effort"].iter().any(|key| fields.has(key));
    if single && fields.has("models") {
        return Err("a role has either `connector`, `model` and `effort`, or a `models` list".into());
    }
    let setups = if single {
        vec![ModelSetup {
            connector: fields.line("connector").ok_or("the setting `connector` is missing")?,
            model: fields.line("model"),
            effort: fields.line("effort"),
        }]
    } else {
        parse_setups(&fields.list("models"))?
    };
    let role = Role { name: name.to_owned(), setups, rules: rules.to_owned(), origin };
    check_role(&role)?;
    Ok(role)
}

fn check_role(role: &Role) -> Result<(), String> {
    check_role_name(&role.name)?;
    check_setups(&role.setups)?;
    check_text(&role.rules)
}

/// One model keeps the `connector`, `model` and `effort` lines that earlier
/// versions read.
fn role_text(role: &Role) -> String {
    let head = match role.setups.as_slice() {
        [setup] => {
            let mut text = format!("connector: {}\n", setup.connector);
            for (key, value) in [("model", &setup.model), ("effort", &setup.effort)] {
                if let Some(value) = value {
                    text.push_str(&format!("{key}: {value}\n"));
                }
            }
            text
        }
        setups => setups_text(setups),
    };
    format!("---\n{head}---\n{}\n", role.rules.trim())
}

fn parse_group(name: &str, text: &str, origin: Origin) -> Result<Group, String> {
    let (fields, text) = front_matter(text)?;
    if let Some(key) = fields.unknown(&["roles", "models"]) {
        return Err(format!("a group has no setting `{key}`"));
    }
    let roles = fields.list("roles").join(", ");
    let group = Group {
        name: name.to_owned(),
        roles: split_roles(&roles),
        setups: parse_setups(&fields.list("models"))?,
        text: text.to_owned(),
        origin,
    };
    check_group(&group)?;
    Ok(group)
}

/// The roles in a list with commas.
#[must_use]
pub fn split_roles(text: &str) -> Vec<String> {
    let names = text.trim().trim_matches(['[', ']']).split(',').map(str::trim);
    names.filter(|name| !name.is_empty()).map(ToOwned::to_owned).collect()
}

fn check_group(group: &Group) -> Result<(), String> {
    check_role_name(&group.name)?;
    if group.roles.is_empty() || group.roles.len() > MAX_MEMBERS {
        return Err(format!("A group has 1 to {MAX_MEMBERS} roles."));
    }
    group.roles.iter().try_for_each(|role| check_role_name(role))?;
    check_setups(&group.setups)?;
    check_text(&group.text)
}

fn group_text(group: &Group) -> String {
    format!(
        "---\nroles: {}\n{}---\n{}\n",
        group.roles.join(", "),
        setups_text(&group.setups),
        group.text.trim()
    )
}

/// One note for each line. Headings and empty lines are for human readers.
fn parse_notes(text: &str) -> Result<Vec<String>, String> {
    let notes = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.strip_prefix("- ").unwrap_or(line).trim().to_owned())
        .collect::<Vec<_>>();
    for note in &notes {
        check_line("A note", note, MAX_NOTE)?;
    }
    if notes.len() > MAX_NOTES {
        return Err(format!("There can be {MAX_NOTES} notes. Remove some first."));
    }
    Ok(notes)
}

fn parse_shared(file: &str, text: &str) -> Result<Parsed, String> {
    check_text(text)?;
    if file == NOTES {
        return parse_notes(text).map(Parsed::Notes);
    }
    let (kind, name) = file.split_once('/').ok_or("this file has no meaning here")?;
    match kind {
        "roles" => {
            parse_role(name.trim_end_matches(".md"), text, Origin::Project).map(Parsed::Role)
        }
        "groups" => {
            parse_group(name.trim_end_matches(".md"), text, Origin::Project).map(Parsed::Group)
        }
        "skills" => {
            let name = name.trim_end_matches("/SKILL.md");
            let (fields, body) = front_matter(text)?;
            if fields.line("name").is_some_and(|other| other != name) {
                return Err("the folder and the skill have different names".into());
            }
            let description = fields.line("description").unwrap_or_default();
            SkillsSettings::default()
                .add(name, &description, body, true)
                .map(Parsed::Skill)
                .map_err(|error| error.to_string())
        }
        _ => Ok(Parsed::Doc),
    }
}

/// The files of a real folder, sorted. A link could lead out of the project.
fn entries(folder: &Path) -> Vec<(String, PathBuf)> {
    if !folder.symlink_metadata().is_ok_and(|found| found.is_dir()) {
        return Vec::new();
    }
    let plain = |name: &str| {
        !name.starts_with('.')
            && name.chars().all(|character| character.is_alphanumeric() || "-_.".contains(character))
    };
    let mut found = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| plain(name))
        .take(MAX_FILES)
        .collect::<Vec<_>>();
    found.sort();
    found
}

fn read_file(path: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_FILE {
        return Err(format!("the file is larger than {} KB", MAX_FILE / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "the file is not UTF-8 text".into())
}

fn shared_paths(root: &Path) -> Vec<(String, PathBuf)> {
    if !root.symlink_metadata().is_ok_and(|found| found.is_dir()) {
        return Vec::new();
    }
    let mut paths = vec![(NOTES.to_owned(), root.join(NOTES))];
    for kind in ["roles", "groups", "docs"] {
        let files = entries(&root.join(kind)).into_iter().filter(|(name, _)| name.ends_with(".md"));
        paths.extend(files.map(|(name, path)| (format!("{kind}/{name}"), path)));
    }
    let skills = entries(&root.join("skills")).into_iter();
    paths.extend(
        skills
            .filter(|(_, path)| path.symlink_metadata().is_ok_and(|found| found.is_dir()))
            .map(|(name, path)| (format!("skills/{name}/SKILL.md"), path.join("SKILL.md"))),
    );
    paths.retain(|(_, path)| path.symlink_metadata().is_ok_and(|found| found.is_file()));
    paths.truncate(MAX_FILES);
    paths
}

/// The usable roles or groups in a folder of the profile, by name.
fn own<T>(
    folder: &Path,
    parse: impl Fn(&str, &str, Origin) -> Result<T, String>,
) -> BTreeMap<String, T> {
    let mut found = BTreeMap::new();
    for (name, path) in entries(folder) {
        let Some(name) = name.strip_suffix(".md") else { continue };
        match read_file(&path).and_then(|text| parse(name, &text, Origin::Profile)) {
            Ok(item) => drop(found.insert(name.to_owned(), item)),
            Err(error) => eprintln!("[storage] {}: {error}", path.display()),
        }
    }
    found
}

/// Reads and writes the roles and notes of every project. Without a root, for
/// example in tests, there are none.
#[derive(Default)]
pub struct ProjectStorage {
    folders: Option<ProjectFolders>,
    /// Set in a window: the projects are the server's.
    remote: Option<Remote>,
}

/// How a window reads the projects of its server. What it read stays for a
/// moment, because the interface asks for the same project many times.
struct Remote {
    calls: crate::desktop_sync::Calls,
    read: std::sync::Mutex<std::collections::HashMap<PathBuf, (std::time::Instant, Contents)>>,
}

const REMOTE_READ_FOR: std::time::Duration = std::time::Duration::from_secs(2);

impl ProjectStorage {
    pub fn open(root: &Path) -> Result<Self, String> {
        Ok(Self { folders: Some(ProjectFolders::open(root)?), remote: None })
    }

    /// The projects of a window's server.
    #[must_use]
    pub fn remote(calls: crate::desktop_sync::Calls) -> Self {
        Self { folders: None, remote: Some(Remote { calls, read: Default::default() }) }
    }

    /// Sends a change to the server and forgets what was read before.
    fn forward<T: serde::de::DeserializeOwned>(&self, call: impl FnOnce() -> crate::desktop_sync::Call) -> Option<Result<T, String>> {
        let remote = self.remote.as_ref()?;
        remote.read.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        Some(crate::desktop_sync::call_as(&*remote.calls, call()))
    }

    /// Forgets what a window read, after the server's projects changed.
    pub fn forget_reads(&self) {
        if let Some(remote) = &self.remote {
            remote.read.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        }
    }

    fn read_remote(remote: &Remote, project: &Path) -> Contents {
        let mut read = remote.read.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, contents)) = read.get(project)
            && at.elapsed() < REMOTE_READ_FOR
        {
            return contents.clone();
        }
        let call = crate::desktop_sync::Call::Contents { project: project.to_owned() };
        match crate::desktop_sync::call_as::<Contents>(&*remote.calls, call) {
            Ok(contents) => {
                read.insert(project.to_owned(), (std::time::Instant::now(), contents.clone()));
                contents
            }
            Err(error) => {
                eprintln!("[storage] {error}");
                Contents::default()
            }
        }
    }

    fn folder(&mut self, project: &Path) -> Result<PathBuf, String> {
        self.folders.as_mut().ok_or("There is no application profile.")?.ensure(project)
    }

    /// The `.akerflux` folder of a project. In the home folder that name is
    /// the profile itself.
    fn shared_root(&self, project: &Path) -> Option<PathBuf> {
        let root = project.join(FOLDER);
        let profile = self.folders.as_ref()?.root().parent()?;
        (root.canonicalize().ok()? != profile.canonicalize().ok()?).then_some(root)
    }

    fn approvals(folder: &Path) -> Approvals {
        let bytes = std::fs::read(folder.join(APPROVALS)).unwrap_or_default();
        // An unreadable file approves nothing.
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    #[must_use]
    pub fn read(&self, project: &Path) -> Contents {
        if let Some(remote) = &self.remote {
            return Self::read_remote(remote, project);
        }
        let mut contents = Contents::default();
        let Some(folder) = self.folders.as_ref().and_then(|folders| folders.find(project)) else {
            return contents;
        };
        let mut roles = own(&folder.join("roles"), parse_role);
        let mut groups = own(&folder.join("groups"), parse_group);
        let notes = read_file(&folder.join(NOTES)).unwrap_or_default();
        let note = |origin| move |text| Note { text, origin };
        contents.notes = parse_notes(&notes).unwrap_or_default().into_iter().map(note(Origin::Profile)).collect();

        let approvals = Self::approvals(&folder);
        contents.allowed = approvals.allowed;
        contents.main_writable = approvals.main_writable;
        contents.by_user = approvals.by_user;
        let root = self.shared_root(project).filter(|_| approvals.allowed);
        for (file, path) in root.map(|root| shared_paths(&root)).unwrap_or_default() {
            let (text, parsed) = match read_file(&path) {
                Ok(text) => {
                    let parsed = parse_shared(&file, &text);
                    (text, parsed)
                }
                Err(error) => (String::new(), Err(error)),
            };
            let hash = format!("{:x}", Sha256::digest(&text));
            let review = match approvals.approved.get(&file) {
                _ if parsed.is_err() => Review::Unusable,
                Some(approved) if *approved == hash => Review::InUse,
                Some(_) => Review::Changed,
                None => Review::New,
            };
            let problem = parsed.as_ref().err().cloned();
            if review == Review::InUse {
                match parsed {
                    Ok(Parsed::Role(role)) => drop(roles.insert(role.name.clone(), role)),
                    Ok(Parsed::Group(group)) => drop(groups.insert(group.name.clone(), group)),
                    Ok(Parsed::Notes(notes)) => {
                        for text in notes {
                            if !contents.notes.iter().any(|known| known.text == text) {
                                contents.notes.push(note(Origin::Project)(text));
                            }
                        }
                    }
                    Ok(Parsed::Skill(skill)) => contents.skills.push(skill),
                    Ok(Parsed::Doc) => contents.docs.push(path),
                    Err(_) => {}
                }
            }
            contents.files.push(SharedFile { file, review, text, hash, problem });
        }
        // A name means one thing. Only files written by hand can break that.
        groups.retain(|name, _| !roles.contains_key(name));
        contents.roles = roles.into_values().collect();
        contents.groups = groups.into_values().collect();
        contents
    }

    pub(crate) fn profile_role(&self, project: &Path, name: &str) -> Result<Option<Role>, String> {
        self.profile_entry(project, name, "roles", parse_role)
    }

    pub(crate) fn profile_group(&self, project: &Path, name: &str) -> Result<Option<Group>, String> {
        self.profile_entry(project, name, "groups", parse_group)
    }

    fn profile_entry<T>(
        &self,
        project: &Path,
        name: &str,
        kind: &str,
        parse: impl FnOnce(&str, &str, Origin) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        check_role_name(name)?;
        let Some(folder) = self.folders.as_ref().and_then(|folders| folders.find(project)) else {
            return Ok(None);
        };
        let path = folder.join(kind).join(format!("{name}.md"));
        if !path.try_exists().map_err(|error| error.to_string())? {
            return Ok(None);
        }
        let text = read_file(&path)?;
        parse(name, &text, Origin::Profile).map(Some)
    }

    pub fn set_role(&mut self, project: &Path, role: &Role) -> Result<(), String> {
        check_role(role)?;
        if self.read(project).group(&role.name).is_some() {
            return Err(format!("`{}` is already a group. Choose another name.", role.name));
        }
        let path = self.folder(project)?.join("roles").join(format!("{}.md", role.name));
        write_file(&path, role_text(role).as_bytes())
    }

    pub fn set_group(&mut self, project: &Path, group: &Group) -> Result<(), String> {
        check_group(group)?;
        let contents = self.read(project);
        if contents.role(&group.name).is_some() {
            return Err(format!("`{}` is already a role. Choose another name.", group.name));
        }
        // The text can still change while a role is missing.
        let before = contents.group(&group.name).map(|group| &*group.roles).unwrap_or_default();
        let unknown = |name: &&String| contents.role(name).is_none() && !before.contains(name);
        if let Some(name) = group.roles.iter().find(unknown) {
            return Err(format!("There is no role `{name}`."));
        }
        let path = self.folder(project)?.join("groups").join(format!("{}.md", group.name));
        write_file(&path, group_text(group).as_bytes())
    }

    /// Removes a role of the profile.
    pub fn remove_role(&mut self, project: &Path, name: &str) -> Result<(), String> {
        let known = self.read(project).role(name).is_some();
        self.remove_file(project, "role", name, known)
    }

    /// Removes a group of the profile.
    pub fn remove_group(&mut self, project: &Path, name: &str) -> Result<(), String> {
        let known = self.read(project).group(name).is_some();
        self.remove_file(project, "group", name, known)
    }

    fn remove_file(
        &mut self,
        project: &Path,
        kind: &str,
        name: &str,
        known: bool,
    ) -> Result<(), String> {
        check_role_name(name)?;
        let path = self.folder(project)?.join(format!("{kind}s")).join(format!("{name}.md"));
        std::fs::remove_file(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound if known => {
                format!("The {kind} `{name}` is a file in the project: {FOLDER}/{kind}s/{name}.md")
            }
            std::io::ErrorKind::NotFound => format!("There is no {kind} `{name}`."),
            _ => error.to_string(),
        })
    }

    /// Lets the groups of the profile follow a role to its new name.
    pub fn rename_in_groups(&mut self, project: &Path, old: &str, new: &str) -> Result<(), String> {
        let folder = self.folder(project)?.join("groups");
        for (name, mut group) in own(&folder, parse_group) {
            if group.roles.iter().any(|role| role == old) {
                for role in group.roles.iter_mut().filter(|role| *role == old) {
                    *role = new.to_owned();
                }
                write_file(&folder.join(format!("{name}.md")), group_text(&group).as_bytes())?;
            }
        }
        Ok(())
    }

    /// Records that the user saved a role or group, or that it is gone.
    pub fn mark_by_user(&mut self, project: &Path, name: &str, saved: bool) -> Result<(), String> {
        if self.read(project).by_user.contains(name) == saved {
            return Ok(());
        }
        self.change_approvals(project, |approvals| {
            if saved {
                approvals.by_user.insert(name.to_owned());
            } else {
                approvals.by_user.remove(name);
            }
        })
    }

    fn change_notes(
        &mut self,
        project: &Path,
        change: impl FnOnce(&mut Vec<String>) -> Result<(), String>,
    ) -> Result<(), String> {
        let path = self.folder(project)?.join(NOTES);
        let text = if path.exists() { read_file(&path)? } else { String::new() };
        let mut notes = parse_notes(&text)?;
        change(&mut notes)?;
        let text = notes.iter().map(|note| format!("- {note}\n")).collect::<String>();
        parse_notes(&text)?;
        write_file(&path, text.as_bytes())
    }

    pub fn add_note(&mut self, project: &Path, note: &str) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::StorageAddNote { project: project.to_owned(), note: note.to_owned() }) {
            return result;
        }
        let note = note.trim().to_owned();
        check_line("A note", &note, MAX_NOTE)?;
        if note.starts_with('#') || note.starts_with("- ") {
            return Err("A note must not start with `#` or `- `.".into());
        }
        self.change_notes(project, |notes| {
            if !notes.contains(&note) {
                notes.push(note);
            }
            Ok(())
        })
    }

    /// Removes the note that starts with `beginning` and returns it.
    pub fn remove_note(&mut self, project: &Path, beginning: &str) -> Result<String, String> {
        use crate::desktop_sync::Call;
        let call = || Call::StorageRemoveNote { project: project.to_owned(), beginning: beginning.to_owned() };
        if let Some(result) = self.forward(call) {
            return result;
        }
        let beginning = beginning.trim();
        let mut removed = String::new();
        self.change_notes(project, |notes| {
            let exact = notes.iter().position(|note| note == beginning);
            let found = (0..notes.len())
                .filter(|index| !beginning.is_empty() && notes[*index].starts_with(beginning))
                .collect::<Vec<_>>();
            let index = match (exact, found.as_slice()) {
                (Some(index), _) => index,
                (None, [index]) => *index,
                (None, []) => return Err("No note of the profile starts like this.".into()),
                _ => return Err("Several notes start like this. Write more of the note.".into()),
            };
            removed = notes.remove(index);
            Ok(())
        })?;
        Ok(removed)
    }

    /// Lets the project have a `.akerflux` folder, or stops using it.
    pub fn allow(&mut self, project: &Path, allowed: bool) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::StorageAllow { project: project.to_owned(), allowed }) {
            return result;
        }
        self.change_approvals(project, |approvals| approvals.allowed = allowed)
    }

    /// Saves the user's choice for the main checkout.
    pub fn set_main_writable(&mut self, project: &Path, writable: bool) -> Result<(), String> {
        use crate::desktop_sync::Call;
        if let Some(result) = self.forward(|| Call::StorageSetMainWritable { project: project.to_owned(), writable }) {
            return result;
        }
        self.change_approvals(project, |approvals| approvals.main_writable = Some(writable))
    }

    /// Approves the text with this hash, which is the one the user has read.
    pub fn approve(&mut self, project: &Path, file: &str, hash: &str) -> Result<(), String> {
        use crate::desktop_sync::Call;
        let call = || Call::StorageApprove { project: project.to_owned(), file: file.to_owned(), hash: hash.to_owned() };
        if let Some(result) = self.forward(call) {
            return result;
        }
        let contents = self.read(project);
        if !contents.allowed {
            return Err(format!("The {FOLDER} folder of this project is not allowed."));
        }
        let found = contents.files.iter().find(|found| found.file == file);
        let found = found.ok_or_else(|| format!("{FOLDER}/{file} does not exist."))?;
        if let Some(problem) = &found.problem {
            return Err(format!("{FOLDER}/{file} is not usable: {problem}."));
        }
        if found.hash != hash {
            return Err(format!("{FOLDER}/{file} has changed. Review it again."));
        }
        self.change_approvals(project, |approvals| {
            approvals.approved.insert(file.to_owned(), hash.to_owned());
        })
    }

    fn change_approvals(
        &mut self,
        project: &Path,
        change: impl FnOnce(&mut Approvals),
    ) -> Result<(), String> {
        let folder = self.folder(project)?;
        let mut approvals = Self::approvals(&folder);
        change(&mut approvals);
        let bytes = serde_json::to_vec(&approvals).map_err(|error| error.to_string())?;
        write_file(&folder.join(APPROVALS), &bytes)
    }
}

impl Contents {
    #[must_use]
    pub fn role(&self, name: &str) -> Option<&Role> {
        self.roles.iter().find(|role| role.name == name)
    }

    #[must_use]
    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|group| group.name == name)
    }

    /// The roles behind the name of a role or group, with what is known about
    /// each. `None` when nothing has the name.
    #[must_use]
    pub fn members(&self, name: &str) -> Option<Vec<(&str, Option<&Role>)>> {
        if let Some(role) = self.role(name) {
            return Some(vec![(&role.name, Some(role))]);
        }
        let group = self.group(name)?;
        Some(group.roles.iter().map(|name| (name.as_str(), self.role(name))).collect())
    }

    /// The models for a new subagent of `name`, a role or a group. A role's own
    /// list wins. A role without one takes the list of `group`, or of the one
    /// group with models that it is in. The second value names that group.
    /// An empty list means that nothing gives the role models.
    pub fn models_for(&self, name: &str, group: Option<&str>) -> Result<(Vec<ModelSetup>, Option<String>), String> {
        let Some(role) = self.role(name) else {
            return match self.group(name) {
                Some(found) if group.is_none() => Ok((found.setups.clone(), Some(found.name.clone()))),
                _ => Err(format!("There is no role `{name}`.")),
            };
        };
        if !role.setups.is_empty() {
            return Ok((role.setups.clone(), None));
        }
        if let Some(group) = group {
            let found = self.group(group).ok_or_else(|| format!("There is no group `{group}`."))?;
            return Ok((found.setups.clone(), Some(found.name.clone())));
        }
        let with_models = self
            .groups
            .iter()
            .filter(|group| !group.setups.is_empty() && group.roles.iter().any(|member| *member == role.name))
            .collect::<Vec<_>>();
        match with_models.as_slice() {
            [] => Ok((Vec::new(), None)),
            [group] => Ok((group.setups.clone(), Some(group.name.clone()))),
            groups => {
                let names = groups.iter().map(|group| group.name.as_str()).collect::<Vec<_>>();
                Err(format!(
                    "The role `{name}` has no models of its own and is in several groups with models: {}. Name one with --group.",
                    names.join(", ")
                ))
            }
        }
    }

    /// What a new subagent hears before its first task. `None` when the
    /// project has nothing to say.
    #[must_use]
    pub fn introduction(&self, role: Option<&str>) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(role) = role.and_then(|name| self.role(name)).filter(|role| !role.rules.is_empty()) {
            parts.push(format!(
                "Your role in this project is `{}`. Its standing rules:\n{}",
                role.name, role.rules
            ));
        }
        if !self.notes.is_empty() {
            let notes = self.notes.iter().map(|note| format!("- {}", note.text));
            parts.push(format!(
                "Notes for the subagents of this project:\n{}",
                notes.collect::<Vec<_>>().join("\n")
            ));
        }
        if !self.docs.is_empty() {
            let docs = self.docs.iter().map(|path| format!("- {}", path.display()));
            parts.push(format!(
                "Project docs, to read when they concern your task:\n{}",
                docs.collect::<Vec<_>>().join("\n")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_from_before_model_lists_keeps_its_model() {
        let old = serde_json::json!({
            "name": "reviewer", "connector": "codex", "model": "gpt-5", "effort": "high", "rules": "", "origin": "project"
        });
        let role: Role = serde_json::from_value(old).unwrap();
        let setup = ModelSetup { connector: "codex".into(), model: Some("gpt-5".into()), effort: Some("high".into()) };
        assert_eq!(role.setups, [setup]);
        let again: Role = serde_json::from_value(serde_json::to_value(&role).unwrap()).unwrap();
        assert_eq!(again, role);
        let group_models = Role { setups: Vec::new(), ..role };
        let again: Role = serde_json::from_value(serde_json::to_value(&group_models).unwrap()).unwrap();
        assert!(again.setups.is_empty(), "an empty list stays empty");
    }
}
