//! Short names that the agents of one project share: paths and commands.
//!
//! A path alias is a symlink in a folder of each chat that sees it, so file
//! tools that do not expand shell variables can use it too. A command alias is
//! text to read. Nothing here runs it, because a run by name would hide the
//! command from the permission checks of the agent that uses the name.

use crate::domain::ThreadId;
use crate::project_folders::{ProjectFolders, set_mode, write_file};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_PER_PROJECT: usize = 100;
const MAX_NAME: usize = 32;
pub(crate) const MAX_VALUE: usize = 1000;
const FILE: &str = "aliases.json";
const AGENT_SCRIPTS_DIR: &str = "agent-scripts";
/// Words that `af alias` reads as its own.
const RESERVED: [&str; 9] = ["add", "agent", "cmd", "help", "list", "path", "rm", "save", "show"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AliasValue {
    Path {
        path: PathBuf,
    },
    Command {
        command: String,
    },
    /// From before roles replaced it. It becomes a role at the next start.
    Agent {
        connector: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
}

impl AliasValue {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Path { .. } => "path",
            Self::Command { .. } => "command",
            Self::Agent { .. } => "agent",
        }
    }

    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Path { path } => path.display().to_string(),
            Self::Command { command } => command.clone(),
            Self::Agent {
                connector,
                model,
                effort,
            } => [Some(connector), model.as_ref(), effort.as_ref()]
                .into_iter()
                .flatten()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let texts = match self {
            Self::Path { path } => vec![
                path.to_str()
                    .ok_or("The path is not valid UTF-8.")?
                    .to_owned(),
            ],
            Self::Command { command } => vec![command.clone()],
            Self::Agent {
                connector,
                model,
                effort,
            } => [Some(connector), model.as_ref(), effort.as_ref()]
                .into_iter()
                .flatten()
                .cloned()
                .collect(),
        };
        for text in texts {
            if text.trim().is_empty() {
                return Err("An alias value must not be empty.".into());
            }
            if text.len() > MAX_VALUE {
                return Err(format!("An alias value is limited to {MAX_VALUE} bytes."));
            }
            // A line break or an escape sequence could hide a part of the
            // value from whoever reads it.
            if text.chars().any(is_hidden) {
                return Err("An alias value must be one line without hidden characters.".into());
            }
        }
        Ok(())
    }
}

/// Control characters and those that change how the text around them looks.
pub(crate) fn is_hidden(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Who sees an alias, besides the chat that added it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    Project,
    /// The subagents that the owner has at the moment.
    Children,
    Chats(BTreeSet<ThreadId>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alias {
    pub name: String,
    pub value: AliasValue,
    pub audience: Audience,
    /// The chat that added it, or `None` for the user.
    pub owner: Option<ThreadId>,
    pub project: PathBuf,
    /// Unix time.
    pub set_at: u64,
}

impl Alias {
    #[must_use]
    pub fn audience_text(&self) -> String {
        match &self.audience {
            Audience::Project => "whole project".into(),
            Audience::Children => format!(
                "subagents of #{}",
                self.owner.map_or(0, ThreadId::get)
            ),
            Audience::Chats(chats) => format!(
                "chats {}",
                self.owner
                    .iter()
                    .chain(chats)
                    .map(|id| format!("#{}", id.get()))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// Checked at every use, so a chat that the user drags to another parent
    /// or project sees what its new place gives it.
    fn seen_by(&self, chat: &ChatPlace) -> bool {
        self.project == chat.project
            && (self.owner == Some(chat.id)
                || match &self.audience {
                    Audience::Project => true,
                    Audience::Children => self.owner.is_some() && self.owner == chat.parent,
                    Audience::Chats(chats) => chats.contains(&chat.id),
                })
    }

    /// Which alias a chat gets when a move left it with two of one name.
    fn rank(&self, chat: &ChatPlace) -> (u8, u64, Option<ThreadId>) {
        let nearness = match self.audience {
            _ if self.owner == Some(chat.id) => 0,
            Audience::Chats(_) => 1,
            Audience::Children => 2,
            Audience::Project => 3,
        };
        (nearness, self.set_at, self.owner)
    }
}

/// Where a chat stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatPlace {
    pub id: ThreadId,
    pub parent: Option<ThreadId>,
    pub project: PathBuf,
}

/// The links of each chat, by project.
type Links = BTreeMap<(PathBuf, ThreadId), BTreeMap<String, PathBuf>>;

#[derive(Default)]
pub struct AliasStore {
    /// Each holds the aliases of its project and one folder of links for each
    /// chat. Without them the aliases live in memory only.
    folders: Option<ProjectFolders>,
    aliases: Vec<Alias>,
    links: Links,
}

pub fn normalize_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let valid = |character: char| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || "-_.".contains(character)
    };
    if name.is_empty()
        || name.len() > MAX_NAME
        || !name.starts_with(|first: char| first.is_ascii_lowercase())
        || !name.chars().all(valid)
    {
        return Err(format!(
            "An alias name has up to {MAX_NAME} lowercase letters, digits, dots, hyphens or underscores and starts with a letter."
        ));
    }
    if RESERVED.contains(&name) {
        return Err(format!("`{name}` is a word of the alias command. Choose another name."));
    }
    Ok(name.to_owned())
}

impl AliasStore {
    /// The aliases that a server sent to a window, which only reads them.
    #[must_use]
    pub fn mirror(aliases: Vec<Alias>) -> Self {
        Self { folders: None, aliases, links: Links::new() }
    }

    #[must_use]
    pub fn all(&self) -> &[Alias] {
        &self.aliases
    }

    /// Reads the aliases kept in the project folders of `root`.
    pub fn open(root: &Path) -> Result<Self, String> {
        let folders = ProjectFolders::open(root)?;
        let (mut aliases, mut links) = (Vec::new(), Links::new());
        for (project, folder) in folders.iter() {
            if let Ok(bytes) = std::fs::read(folder.join(FILE)) {
                match serde_json::from_slice::<Vec<Alias>>(&bytes) {
                    Ok(stored) => aliases
                        .extend(stored.into_iter().filter(|alias| alias.project == project)),
                    Err(error) => eprintln!("[aliases] {}: {error}", folder.display()),
                }
            }
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let id = entry.file_name().to_str().and_then(|name| name.parse().ok());
                let Some(id) = id.map(ThreadId::new) else { continue };
                let found = links.entry((project.to_owned(), id)).or_default();
                for link in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                    if let (Ok(name), Ok(target)) =
                        (link.file_name().into_string(), std::fs::read_link(link.path()))
                    {
                        found.insert(name, target);
                    }
                }
            }
        }
        Ok(Self {
            folders: Some(folders),
            aliases,
            links,
        })
    }

    /// Where the project folders are.
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.folders.as_ref().map(ProjectFolders::root)
    }

    /// The only part of the mirror that agents can use as a writable root.
    pub(crate) fn agent_scripts_dir(&self, project: &Path) -> Option<PathBuf> {
        let mirror = self.folders.as_ref()?.find(project)?;
        let path = mirror.join(AGENT_SCRIPTS_DIR);
        if !mirror.symlink_metadata().ok()?.is_dir() || !path.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        path.canonicalize().ok()
    }

    pub(crate) fn ensure_agent_scripts_dir(&mut self, project: &Path) -> Result<Option<PathBuf>, String> {
        let Some(folders) = self.folders.as_mut() else { return Ok(None) };
        let path = folders.ensure(project)?.join(AGENT_SCRIPTS_DIR);
        match std::fs::create_dir(&path) {
            Ok(()) => set_mode(&path, 0o700).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
        self.agent_scripts_dir(project)
            .map(Some)
            .ok_or_else(|| format!("{} must be a directory without a symbolic link", path.display()))
    }

    /// The path that reaches a path alias from one chat.
    #[must_use]
    pub fn link(&self, chat: &ChatPlace, name: &str) -> Option<PathBuf> {
        let folder = self.folders.as_ref()?.get(&chat.project)?;
        Some(folder.join(chat.id.get().to_string()).join(name))
    }

    #[must_use]
    pub fn in_project(&self, project: &Path) -> Vec<&Alias> {
        let mut found = self
            .aliases
            .iter()
            .filter(|alias| alias.project == project)
            .collect::<Vec<_>>();
        found.sort_by(|a, b| (&a.name, a.owner).cmp(&(&b.name, b.owner)));
        found
    }

    /// The setups for subagents that are not roles yet.
    #[must_use]
    pub fn agents(&self) -> Vec<&Alias> {
        let is_agent = |alias: &&Alias| matches!(alias.value, AliasValue::Agent { .. });
        self.aliases.iter().filter(is_agent).collect()
    }

    /// The aliases one chat sees, one for each name.
    #[must_use]
    pub fn visible(&self, chat: &ChatPlace) -> Vec<&Alias> {
        let mut found = BTreeMap::<&str, &Alias>::new();
        for alias in self.aliases.iter().filter(|alias| alias.seen_by(chat)) {
            found
                .entry(&alias.name)
                .and_modify(|current| {
                    if alias.rank(chat) < current.rank(chat) {
                        *current = alias;
                    }
                })
                .or_insert(alias);
        }
        found.into_values().collect()
    }

    /// Adds an alias, or replaces the one its owner has under the same name.
    /// A name that somebody else already uses for one of the same chats is
    /// refused, so a name never changes its meaning behind a reader's back.
    pub fn set(&mut self, alias: Alias, chats: &[ChatPlace]) -> Result<(), String> {
        let name = normalize_name(&alias.name)?;
        alias.value.validate()?;
        let same = |other: &Alias| {
            other.name == name && other.owner == alias.owner && other.project == alias.project
        };
        let taken = self
            .aliases
            .iter()
            .filter(|other| other.name == name && !same(other))
            .find(|other| {
                chats
                    .iter()
                    .any(|chat| alias.seen_by(chat) && other.seen_by(chat))
                    || (other.owner.is_none() && other.project == alias.project)
            });
        if let Some(other) = taken {
            let owner = other
                .owner
                .map_or_else(|| "the user".into(), |id| format!("chat #{}", id.get()));
            return Err(format!(
                "`{name}` is already used by {owner} for {}. Choose another name.",
                other.audience_text()
            ));
        }
        let mut next = self.aliases.clone();
        next.retain(|other| !same(other));
        if next.iter().filter(|other| other.project == alias.project).count() >= MAX_PER_PROJECT {
            return Err(format!(
                "This project already has {MAX_PER_PROJECT} aliases. Remove some first, for example with `af alias rm --all`."
            ));
        }
        next.push(Alias { name, ..alias });
        self.commit(next, chats)
    }

    /// Replaces the exact displayed entry without changing its owner or readers.
    pub(crate) fn replace_value(&mut self, previous: &Alias, value: AliasValue, set_at: u64, chats: &[ChatPlace]) -> Result<Alias, String> {
        value.validate()?;
        let mut next = self.aliases.clone();
        let found = next.iter_mut().find(|alias| *alias == previous)
            .ok_or("The alias changed before it could be replaced.")?;
        found.value = value;
        found.set_at = set_at;
        let alias = found.clone();
        self.commit(next, chats)?;
        Ok(alias)
    }

    /// Removes the chosen aliases of a project and returns how many there were.
    pub fn remove(
        &mut self,
        project: &Path,
        chosen: impl Fn(&Alias) -> bool,
        chats: &[ChatPlace],
    ) -> Result<usize, String> {
        let mut next = self.aliases.clone();
        next.retain(|alias| alias.project != project || !chosen(alias));
        let removed = self.aliases.len() - next.len();
        if removed > 0 {
            self.commit(next, chats)?;
        }
        Ok(removed)
    }

    /// Points the links at what each chat sees now.
    pub fn refresh(&mut self, chats: &[ChatPlace]) -> Result<(), String> {
        self.update_links(chats)
    }

    fn commit(&mut self, next: Vec<Alias>, chats: &[ChatPlace]) -> Result<(), String> {
        if let Some(folders) = &mut self.folders {
            let of = |aliases: &[Alias], project: &Path| {
                let own = aliases.iter().filter(|alias| alias.project == project);
                own.cloned().collect::<Vec<_>>()
            };
            let projects = self.aliases.iter().chain(&next).map(|alias| &alias.project);
            for project in projects.collect::<BTreeSet<_>>() {
                let aliases = of(&next, project);
                if aliases != of(&self.aliases, project) {
                    folders
                        .ensure(project)
                        .and_then(|folder| save(&folder, &aliases))
                        .map_err(|error| format!("Could not save the aliases: {error}"))?;
                }
            }
        }
        self.aliases = next;
        self.update_links(chats)
    }

    fn update_links(&mut self, chats: &[ChatPlace]) -> Result<(), String> {
        let mut wanted = Links::new();
        for chat in chats {
            let links = self
                .visible(chat)
                .into_iter()
                .filter_map(|alias| match &alias.value {
                    AliasValue::Path { path } => Some((alias.name.clone(), path.clone())),
                    _ => None,
                })
                .collect::<BTreeMap<_, _>>();
            if !links.is_empty() {
                wanted.insert((chat.project.clone(), chat.id), links);
            }
        }
        let Some(folders) = self.folders.as_mut().filter(|_| wanted != self.links) else {
            return Ok(());
        };
        for key in self.links.keys().chain(wanted.keys()).collect::<BTreeSet<_>>() {
            let (old, new) = (self.links.get(key), wanted.get(key));
            if old != new {
                let folder = folders.ensure(&key.0)?.join(key.1.get().to_string());
                write_links(&folder, old, new)
                    .map_err(|error| format!("Could not link {}: {error}", folder.display()))?;
            }
        }
        self.links = wanted;
        Ok(())
    }
}

fn save(folder: &Path, aliases: &[Alias]) -> Result<(), String> {
    let bytes = serde_json::to_vec(aliases).map_err(|error| error.to_string())?;
    write_file(&folder.join(FILE), &bytes)
}

#[cfg(unix)]
fn write_links(
    folder: &Path,
    old: Option<&BTreeMap<String, PathBuf>>,
    new: Option<&BTreeMap<String, PathBuf>>,
) -> std::io::Result<()> {
    let is_link =
        |path: &Path| path.symlink_metadata().is_ok_and(|found| found.file_type().is_symlink());
    if folder.exists() {
        set_mode(folder, 0o700)?;
    } else if new.is_some() {
        std::fs::create_dir(folder)?;
    }
    for name in old.into_iter().flat_map(BTreeMap::keys) {
        let link = folder.join(name);
        // Only links are ours to remove.
        if new.is_none_or(|new| !new.contains_key(name)) && is_link(&link) {
            std::fs::remove_file(link)?;
        }
    }
    let Some(new) = new else {
        let _ = std::fs::remove_dir(folder);
        return Ok(());
    };
    for (name, target) in new {
        let link = folder.join(name);
        if std::fs::read_link(&link).is_ok_and(|current| current == *target) {
            continue;
        }
        if is_link(&link) {
            std::fs::remove_file(&link)?;
        }
        std::os::unix::fs::symlink(target, link)?;
    }
    // An editor that saves by renaming a new file over the old one would turn
    // a link into a separate copy. In a read-only folder it fails instead.
    set_mode(folder, 0o500)
}

#[cfg(not(unix))]
fn write_links(
    _folder: &Path,
    _old: Option<&BTreeMap<String, PathBuf>>,
    _new: Option<&BTreeMap<String, PathBuf>>,
) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Puts the `af` command into `folder`.
#[cfg(unix)]
pub fn install_command(folder: &Path, executable: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let link = folder.join("af");
    if std::fs::read_link(&link).ok().as_deref() != Some(executable) {
        let fresh = folder.join(format!(".af-{}", std::process::id()));
        let _ = std::fs::remove_file(&fresh);
        std::os::unix::fs::symlink(executable, &fresh)?;
        std::fs::rename(fresh, link)?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn install_command(_folder: &Path, _executable: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Whether a canonical path belongs to the project: it is inside the project
/// folder or inside another Git worktree of the same repository.
#[must_use]
pub fn belongs_to_project(project: &Path, path: &Path) -> bool {
    path.starts_with(project)
        || repository(project).is_some_and(|(top, repo)| {
            top == project && repository(path).is_some_and(|(_, other)| other == repo)
        })
}

/// The top folder of the worktree around `path` and its shared Git directory.
pub(crate) fn repository(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let top = path.ancestors().find(|folder| folder.join(".git").exists())?;
    let git = top.join(".git");
    if git.is_dir() {
        return Some((top.to_owned(), git.canonicalize().ok()?));
    }
    let text = std::fs::read_to_string(&git).ok()?;
    let entry = top.join(text.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
    // The repository has to name this worktree too. A `.git` file alone could
    // claim any folder for the project.
    let back = std::fs::read_to_string(entry.join("gitdir")).ok()?;
    if entry.join(back.trim()).canonicalize().ok()? != git.canonicalize().ok()? {
        return None;
    }
    let common = std::fs::read_to_string(entry.join("commondir")).ok()?;
    Some((top.to_owned(), entry.join(common.trim()).canonicalize().ok()?))
}

#[cfg(all(test, unix))]
#[path = "../tests/support/temp_dir.rs"]
mod test_temp_dir;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use super::test_temp_dir::TempDirWithReadOnlyChildren;

    fn scratch() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&root).unwrap();
        tempfile::tempdir_in(root).unwrap()
    }

    fn id(value: u64) -> ThreadId {
        ThreadId::new(value)
    }

    fn chat(value: u64, parent: Option<u64>, project: &str) -> ChatPlace {
        ChatPlace {
            id: id(value),
            parent: parent.map(id),
            project: project.into(),
        }
    }

    fn alias(name: &str, owner: u64, audience: Audience, target: &Path) -> Alias {
        Alias {
            name: name.into(),
            value: AliasValue::Path {
                path: target.into(),
            },
            audience,
            owner: Some(id(owner)),
            project: "/p".into(),
            set_at: 10,
        }
    }

    fn names(store: &AliasStore, chat: &ChatPlace) -> Vec<String> {
        store.visible(chat).iter().map(|alias| alias.name.clone()).collect()
    }

    #[test]
    fn names_are_short_safe_file_names() {
        for good in ["spec", "logo.png", "a", "run_2-b"] {
            assert_eq!(normalize_name(good).unwrap(), good);
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in ["", "..", "a/b", "A", "2x", "a b", "rm", "path", "-x", &long] {
            assert!(normalize_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn values_that_could_hide_text_are_refused() {
        for command in ["ls\nrm -rf x", "ls \u{1b}[8m; rm x", " "] {
            let value = AliasValue::Command {
                command: command.into(),
            };
            assert!(value.validate().is_err(), "{command:?}");
        }
    }

    #[test]
    fn each_audience_follows_the_place_of_a_chat() {
        let mut store = AliasStore::default();
        let mut chats = vec![
            chat(1, None, "/p"),
            chat(2, Some(1), "/p"),
            chat(3, None, "/p"),
            chat(4, Some(3), "/p"),
            chat(5, None, "/other"),
        ];
        let target = Path::new("/p/file");
        store.set(alias("all", 1, Audience::Project, target), &chats).unwrap();
        store.set(alias("kids", 1, Audience::Children, target), &chats).unwrap();
        let group = Audience::Chats([id(4)].into());
        store.set(alias("some", 1, group, target), &chats).unwrap();

        assert_eq!(names(&store, &chats[0]), ["all", "kids", "some"], "the owner sees all");
        assert_eq!(names(&store, &chats[1]), ["all", "kids"]);
        assert_eq!(names(&store, &chats[2]), ["all"]);
        assert_eq!(names(&store, &chats[3]), ["all", "some"]);
        assert!(names(&store, &chats[4]).is_empty(), "another project");

        chats[1].parent = Some(id(3));
        assert_eq!(names(&store, &chats[1]), ["all"], "dragged to another parent");
        chats[3].parent = Some(id(1));
        assert_eq!(names(&store, &chats[3]), ["all", "kids", "some"]);
        chats[3].project = "/other".into();
        assert!(names(&store, &chats[3]).is_empty(), "dragged to another project");
    }

    #[test]
    fn nobody_can_change_the_meaning_of_a_name_another_chat_uses() {
        let mut store = AliasStore::default();
        let chats = [
            chat(1, None, "/p"),
            chat(2, Some(1), "/p"),
            chat(3, None, "/p"),
            chat(4, Some(3), "/p"),
        ];
        let (first, second) = (Path::new("/p/a"), Path::new("/p/b"));
        store.set(alias("x", 1, Audience::Children, first), &chats).unwrap();
        store
            .set(alias("x", 3, Audience::Children, second), &chats)
            .expect("no chat sees both");
        let error = store.set(alias("x", 2, Audience::Project, second), &chats).unwrap_err();
        assert!(error.contains("chat #1"), "{error}");
        store.set(alias("x", 1, Audience::Children, second), &chats).expect("the owner can");

        // A move is allowed to bring two aliases of one name together.
        let moved = chat(2, Some(3), "/p");
        assert_eq!(store.visible(&moved)[0].owner, Some(id(3)));
    }

    #[test]
    fn links_follow_the_audience_and_aliases_last_until_removed() {
        let root = TempDirWithReadOnlyChildren(scratch());
        let target = root.path().join("target.txt");
        std::fs::write(&target, "text").unwrap();
        let base = root.path().join("af");
        let mut store = AliasStore::open(&base).unwrap();
        let mut chats = vec![chat(1, None, "/p"), chat(2, Some(1), "/p"), chat(3, None, "/p")];
        store.set(alias("t.txt", 1, Audience::Children, &target), &chats).unwrap();

        let link = |chat: &ChatPlace| store.link(chat, "t.txt").unwrap();
        let (own, child, other) = (link(&chats[0]), link(&chats[1]), link(&chats[2]));
        assert_eq!(own, base.join("p/1/t.txt"), "next to other state of the project");
        assert_eq!(std::fs::read_to_string(&own).unwrap(), "text");
        assert_eq!(std::fs::read_to_string(&child).unwrap(), "text");
        assert!(!other.exists());
        assert!(std::fs::write(child.with_file_name("new"), "x").is_err(), "a read-only folder");
        std::fs::write(&child, "changed").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "changed");

        chats[1].parent = Some(id(3));
        store.refresh(&chats).unwrap();
        assert!(!child.exists(), "the chat has another parent now");

        // A restart reads the aliases and the links it left behind. This one
        // was set decades ago, and age does not end it.
        assert!(base.join("p/aliases.json").is_file());
        let mut store = AliasStore::open(&base).unwrap();
        store.refresh(&chats).unwrap();
        assert_eq!(names(&store, &chats[0]), ["t.txt"]);
        assert!(own.exists());

        let elsewhere = Path::new("/other");
        assert_eq!(store.remove(elsewhere, |_| true, &chats).unwrap(), 0);
        assert_eq!(store.remove(Path::new("/p"), |_| true, &chats).unwrap(), 1);
        assert!(!own.exists());
        assert!(AliasStore::open(&base).unwrap().visible(&chats[0]).is_empty());
        assert!(target.exists());
    }

    #[test]
    fn worktrees_of_the_repository_belong_to_the_project() {
        let root = scratch();
        let base = root.path().canonicalize().unwrap();
        let project = base.join("project");
        let git = |folder: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
                .args(args)
                .current_dir(folder)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        };
        std::fs::create_dir(&project).unwrap();
        git(&project, &["init", "-q"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&project, &["worktree", "add", "-q", "../tree"]);
        let tree = base.join("tree");
        assert!(belongs_to_project(&project, &project.join("src")));
        assert!(belongs_to_project(&project, &tree));
        assert!(belongs_to_project(&tree, &project));
        assert!(!belongs_to_project(&project, &base));

        // A folder cannot join by copying the `.git` file of a worktree.
        let fake = base.join("fake");
        std::fs::create_dir(&fake).unwrap();
        std::fs::copy(tree.join(".git"), fake.join(".git")).unwrap();
        assert!(!belongs_to_project(&project, &fake));
    }
}
