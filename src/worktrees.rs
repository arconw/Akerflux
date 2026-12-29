//! Git worktrees that Akerflux makes for subagents, one folder and one branch
//! for each, in the project folder of the profile.
//!
//! A worktree may hold the only copy of somebody's work. So a removal starts
//! from a record of what Akerflux created, never from what is on the disk, and
//! goes ahead without the user only when Git shows that nothing would be lost.
//! Git commands can take long: only background threads may call [`Worktrees`]
//! methods that say so.

use crate::aliases::repository;
use crate::domain::ThreadId;
use crate::project_folders::{ProjectFolders, write_file};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const FILE: &str = "worktrees.json";
/// Short, because agents type paths below it.
const FOLDER: &str = "w";
const MAX_NAME: usize = 24;
/// How long a build folder has to be unused before it counts as old.
pub const CLEAN_AFTER_DAYS: u64 = 14;

/// Where a chat works when that is not its project folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatWorktree {
    pub name: String,
    pub project: PathBuf,
    /// The project folder inside the worktree. It is below the top of the
    /// worktree when the project is a part of its repository.
    pub folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// Also the name of its branch.
    pub name: String,
    pub chat: ThreadId,
    /// The folder whose commit it starts from.
    source: PathBuf,
    /// The branch it started from, which is where its work is merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    /// Whether the folder and the branch are ours. Before that, a branch of
    /// this name belongs to somebody else.
    #[serde(default)]
    created: bool,
    #[serde(skip)]
    state: Option<State>,
    #[serde(skip)]
    problem: Option<String>,
    #[serde(skip)]
    busy: bool,
}

/// What a removal would lose.
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    changed_files: usize,
    unmerged_commits: usize,
    /// Changes with the commits and the list of changed files.
    mark: String,
}

impl State {
    fn is_safe(&self) -> bool {
        self.changed_files == 0 && self.unmerged_commits == 0
    }

    fn text(&self) -> String {
        let count = |count: usize, one: &str, many: &str| match count {
            0 => None,
            1 => Some(format!("1 {one}")),
            count => Some(format!("{count} {many}")),
        };
        let lost = [
            count(self.unmerged_commits, "commit not merged", "commits not merged"),
            count(self.changed_files, "changed file", "changed files"),
        ];
        let lost = lost.into_iter().flatten().collect::<Vec<_>>();
        if lost.is_empty() { "merged, clean".into() } else { lost.join(", ") }
    }
}

impl Worktree {
    #[must_use]
    pub fn status(&self) -> String {
        match (&self.problem, &self.state) {
            (Some(problem), _) => problem.clone(),
            (None, Some(state)) => state.text(),
            _ if self.busy => "checking".into(),
            _ if !self.created => "not created yet".into(),
            _ => "not checked yet".into(),
        }
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Identifies the state that the user sees. Empty when nothing is at risk.
    #[must_use]
    pub fn risk(&self) -> &str {
        match &self.state {
            Some(state) if !state.is_safe() => &state.mark,
            _ => "",
        }
    }
}

/// What the server last found about a worktree. The list file does not keep
/// it, but windows of the server need it to warn before a removal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    /// Changed files, unmerged commits and the mark the user confirms.
    state: Option<(usize, usize, String)>,
    problem: Option<String>,
    busy: bool,
}

impl Worktree {
    #[must_use]
    pub fn live(&self) -> Live {
        Live {
            state: self.state.as_ref().map(|state| (state.changed_files, state.unmerged_commits, state.mark.clone())),
            problem: self.problem.clone(),
            busy: self.busy,
        }
    }

    #[must_use]
    pub fn with_live(mut self, live: Live) -> Self {
        self.state = live
            .state
            .map(|(changed_files, unmerged_commits, mark)| State { changed_files, unmerged_commits, mark });
        self.problem = live.problem;
        self.busy = live.busy;
        self
    }
}

/// One worktree to look at, as the chats were when the check was planned.
pub struct Candidate {
    pub project: PathBuf,
    pub name: String,
    pub chat: ThreadId,
    /// Without its chat a worktree goes away as soon as nothing would be lost.
    pub chat_exists: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Done,
    /// A program still runs in the folder.
    InUse,
}

/// A build folder that nothing was written to for a while. It can be built
/// again, so only disk space is at stake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct BuildFolder {
    pub worktree: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub unused_days: u64,
}

/// The last search for build folders in a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Cleaning {
    pub busy: bool,
    pub days: u64,
    /// Whether the folders are gone or only listed.
    pub removed: bool,
    pub folders: Vec<BuildFolder>,
    pub problem: Option<String>,
}

type Records = BTreeMap<PathBuf, Vec<Worktree>>;

struct Inner {
    folders: Mutex<ProjectFolders>,
    records: Mutex<Records>,
    /// Held while Git adds or removes a worktree.
    git: Mutex<()>,
    cleaning: Mutex<BTreeMap<PathBuf, Cleaning>>,
}

#[derive(Clone)]
pub struct Worktrees(Arc<Inner>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = crate::git_diff::command(folder)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("Git is not available: {error}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_owned());
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(if message.is_empty() { format!("Git exited with {}", output.status) } else { message })
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| format!("{} is not valid UTF-8.", path.display()))
}

fn commit(folder: &Path, name: &str) -> Option<String> {
    git(folder, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")]).ok()
}

fn current_branch(folder: &Path) -> Option<String> {
    git(folder, &["symbolic-ref", "--short", "--quiet", "HEAD"]).ok()
}

/// A name that is safe as a folder and as a Git branch.
pub fn check_name(name: &str) -> Result<(), String> {
    let valid = |character: char| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    };
    if name.len() > MAX_NAME
        || !name.starts_with(|first: char| first.is_ascii_lowercase())
        || !name.chars().all(valid)
    {
        return Err(format!(
            "A worktree name has up to {MAX_NAME} lowercase letters, digits or hyphens and starts with a letter."
        ));
    }
    Ok(())
}

impl Worktrees {
    pub fn open(root: &Path) -> Result<Self, String> {
        let folders = ProjectFolders::open(root)?;
        let mut records = Records::new();
        for (project, folder) in folders.iter() {
            let Ok(bytes) = std::fs::read(folder.join(FILE)) else { continue };
            // Going on without the list would forget the worktrees in it.
            let stored = serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", folder.join(FILE).display()))?;
            records.insert(project.to_owned(), stored);
        }
        Ok(Self(Arc::new(Inner {
            folders: Mutex::new(folders),
            records: Mutex::new(records),
            git: Mutex::new(()),
            cleaning: Mutex::default(),
        })))
    }

    #[must_use]
    pub fn in_project(&self, project: &Path) -> Vec<Worktree> {
        lock(&self.0.records).get(project).cloned().unwrap_or_default()
    }

    #[must_use]
    pub fn all(&self) -> Vec<(PathBuf, Worktree)> {
        let records = lock(&self.0.records);
        let rows = records.iter().flat_map(|(project, rows)| {
            rows.iter().map(|row| (project.clone(), row.clone()))
        });
        rows.collect()
    }

    /// The top folder of a worktree, whether it exists or not.
    pub fn path(&self, project: &Path, name: &str) -> Result<PathBuf, String> {
        let folder = lock(&self.0.folders).ensure(project)?;
        let folder = folder.canonicalize().map_err(|error| error.to_string())?;
        Ok(folder.join(FOLDER).join(name))
    }

    fn change(&self, project: &Path, change: impl FnOnce(&mut Vec<Worktree>)) -> Result<(), String> {
        let folder = lock(&self.0.folders).ensure(project)?;
        let mut records = lock(&self.0.records);
        let mut next = records.get(project).cloned().unwrap_or_default();
        change(&mut next);
        let bytes = serde_json::to_vec(&next).map_err(|error| error.to_string())?;
        write_file(&folder.join(FILE), &bytes)?;
        records.insert(project.to_owned(), next);
        Ok(())
    }

    /// Changes what is known about a worktree in this run only.
    fn note(&self, project: &Path, name: &str, change: impl FnOnce(&mut Worktree)) {
        let mut records = lock(&self.0.records);
        let rows = records.get_mut(project).into_iter().flatten();
        if let Some(row) = rows.into_iter().find(|row| row.name == name) {
            change(row);
        }
    }

    fn get(&self, project: &Path, name: &str) -> Result<Worktree, String> {
        let rows = self.in_project(project);
        let row = rows.into_iter().find(|row| row.name == name);
        row.ok_or_else(|| format!("There is no worktree `{name}`."))
    }

    /// Gives a name to a chat. One whose chat is gone goes to the new chat
    /// with everything in it. [`Self::create`] makes the folder.
    pub fn reserve(
        &self,
        project: &Path,
        source: &Path,
        name: &str,
        chat: ThreadId,
        exists: impl Fn(ThreadId) -> bool,
    ) -> Result<ChatWorktree, String> {
        check_name(name)?;
        let (top, _) =
            repository(project).ok_or("This project is not in a Git repository, so it has no worktrees.")?;
        let inner = project.strip_prefix(&top).map_err(|error| error.to_string())?;
        if let Ok(taken) = self.get(project, name)
            && exists(taken.chat)
        {
            return Err(format!("Chat #{} already works in the worktree `{name}`.", taken.chat.get()));
        }
        let folder = self.path(project, name)?.join(inner);
        self.change(project, |rows| match rows.iter_mut().find(|row| row.name == name) {
            Some(row) => row.chat = chat,
            None => rows.push(Worktree {
                name: name.to_owned(),
                chat,
                source: source.to_owned(),
                base: None,
                created: false,
                state: None,
                problem: None,
                busy: false,
            }),
        })?;
        Ok(ChatWorktree { name: name.to_owned(), project: project.to_owned(), folder })
    }

    /// Makes the folder of a worktree if it is not there. Runs Git.
    pub fn create(&self, worktree: &ChatWorktree) -> Result<(), String> {
        let result = self.create_folder(&worktree.project, &worktree.name);
        if result.is_ok() && !worktree.folder.is_dir() {
            return Err(format!(
                "The project folder is not in the last commit, so the worktree `{}` does not have it.",
                worktree.name
            ));
        }
        result
    }

    fn create_folder(&self, project: &Path, name: &str) -> Result<(), String> {
        let _git = lock(&self.0.git);
        let row = self.get(project, name)?;
        let path = self.path(project, name)?;
        if path.symlink_metadata().is_ok() {
            return if row.created {
                Ok(())
            } else {
                Err(format!("{} already exists.", path.display()))
            };
        }
        let source = if row.source.is_dir() { &*row.source } else { project };
        let branch = format!("refs/heads/{name}");
        let known = commit(source, &branch);
        if known.is_some() && !row.created {
            return Err(format!(
                "The branch `{name}` already exists. Choose another worktree name."
            ));
        }
        let head = commit(source, "HEAD").ok_or("The repository has no commit yet.")?;
        let base = current_branch(source);
        let place = text(&path)?;
        if row.created {
            // Somebody deleted the folder, and Git still knows it.
            let _ = git(source, &["worktree", "remove", place]);
        }
        let set = |created: bool, base: Option<String>| {
            self.change(project, |rows| {
                for row in rows.iter_mut().filter(|row| row.name == name) {
                    row.created = created;
                    row.base.clone_from(&base);
                    row.state = None;
                    row.problem = None;
                }
            })
        };
        // Recorded first, so a crash cannot leave a worktree that nobody
        // tracks. The branch did not exist a moment ago.
        if known.is_some() {
            return git(source, &["worktree", "add", "--quiet", place, name]).map(drop);
        }
        set(true, base)?;
        git(source, &["worktree", "add", "--quiet", "-b", name, place, &head]).map(drop).inspect_err(
            |_| {
                if path.symlink_metadata().is_err() {
                    let _ = git(source, &["update-ref", "-d", &branch, &head]);
                    let _ = set(false, None);
                }
            },
        )
    }

    fn inspect(project: &Path, row: &Worktree, path: &Path) -> Result<State, String> {
        if !is_ours(project, path) {
            return Err("The repository of this worktree is not available.".into());
        }
        let status = git(
            path,
            &["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"],
        )?;
        let head = commit(path, "HEAD").ok_or("The worktree has no commit.")?;
        let tip = commit(path, &format!("refs/heads/{}", row.name));
        let unmerged_commits = Self::unmerged(project, row, [Some(&head), tip.as_ref()])?;
        let mut mark = Sha256::new();
        for part in [&status, &head, tip.as_ref().unwrap_or(&head)] {
            mark.update(part);
            mark.update([0]);
        }
        Ok(State {
            changed_files: status.lines().count(),
            unmerged_commits,
            mark: format!("{:x}", mark.finalize()),
        })
    }

    /// Commits that neither the branch it started from, the branch of the
    /// project folder, nor their upstreams have.
    fn unmerged(project: &Path, row: &Worktree, tips: [Option<&String>; 2]) -> Result<usize, String> {
        let targets = [row.base.clone(), current_branch(project)]
            .into_iter()
            .flatten()
            .filter(|name| *name != row.name)
            .flat_map(|name| [format!("refs/heads/{name}"), format!("{name}@{{upstream}}")])
            .filter_map(|name| commit(project, &name))
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return Err("There is no branch to compare this worktree with.".into());
        }
        let mut args = vec!["rev-list", "--count"];
        args.extend(tips.into_iter().flatten().map(String::as_str));
        args.push("--not");
        args.extend(targets.iter().map(String::as_str));
        git(project, &args)?.parse().map_err(|_| "Git returned no number.".into())
    }

    /// Looks at a worktree again, and removes it if its chat is gone and
    /// nothing would be lost. Runs Git.
    pub fn check(&self, candidate: &Candidate) -> Removal {
        let (project, name) = (&candidate.project, &*candidate.name);
        self.note(project, name, |row| row.busy = true);
        let result = if !candidate.chat_exists {
            self.remove(candidate, None)
        } else {
            let _git = lock(&self.0.git);
            self.refresh(project, name).map(|_| Removal::Done)
        };
        self.note(project, name, |row| row.busy = false);
        // The reason is in the record, for the list.
        result.unwrap_or(Removal::Done)
    }

    /// Reads the state of a worktree that has a folder.
    fn refresh(&self, project: &Path, name: &str) -> Result<Option<State>, String> {
        let row = self.get(project, name)?;
        let path = self.path(project, name)?;
        if !row.created || path.symlink_metadata().is_err() {
            self.note(project, name, |row| (row.state, row.problem) = (None, None));
            return Ok(None);
        }
        let state = Self::inspect(project, &row, &path);
        self.note(project, name, |row| {
            row.problem = state.as_ref().err().cloned();
            row.state = state.as_ref().ok().cloned();
        });
        state.map(Some)
    }

    /// Removes a worktree and its branch. `accepted` is the [`Worktree::risk`]
    /// that the user agreed to lose. Runs Git.
    pub fn remove(&self, candidate: &Candidate, accepted: Option<&str>) -> Result<Removal, String> {
        let _git = lock(&self.0.git);
        let (project, name) = (&*candidate.project, &*candidate.name);
        let row = self.get(project, name)?;
        if row.chat != candidate.chat {
            return Err(format!("The worktree `{name}` belongs to another chat now."));
        }
        let path = self.path(project, name)?;
        let place = text(&path)?;
        let branch = format!("refs/heads/{name}");
        let forget = || {
            self.change(project, |rows| {
                if candidate.chat_exists {
                    // The chat gets a new one under this name when it goes on.
                    for row in rows.iter_mut().filter(|row| row.name == name) {
                        (row.created, row.state, row.problem) = (false, None, None);
                    }
                } else {
                    rows.retain(|row| row.name != name);
                }
            })
        };
        let Some(state) = self.refresh(project, name)? else {
            if candidate.chat_exists {
                return Ok(Removal::Done);
            }
            if row.created {
                // The folder is gone. A branch with work in it stays.
                let _ = git(project, &["worktree", "remove", place]);
                if let Some(tip) = commit(project, &branch)
                    && Self::unmerged(project, &row, [Some(&tip), None]) == Ok(0)
                {
                    git(project, &["branch", "--quiet", "-D", name])?;
                }
            }
            return forget().map(|()| Removal::Done);
        };
        let accepted = accepted.filter(|risk| !risk.is_empty());
        let force = accepted.is_some_and(|risk| risk == state.mark);
        if !state.is_safe() && !force {
            return Err(match accepted {
                Some(_) => format!("The worktree `{name}` has changed: {}.", state.text()),
                None => format!(
                    "The worktree `{name}` has work that would be lost: {}. Only the user can remove it.",
                    state.text()
                ),
            });
        }
        if in_use(&path) {
            return Ok(Removal::InUse);
        }
        // Without --force Git checks once more that the folder is clean.
        let mut args = vec!["worktree", "remove"];
        args.extend(force.then_some("--force"));
        args.push(place);
        git(project, &args).inspect_err(|error| {
            self.note(project, name, |row| row.problem = Some(error.clone()));
        })?;
        if commit(project, &branch).is_some() {
            git(project, &["branch", "--quiet", "-D", name])?;
        }
        forget().map(|()| Removal::Done)
    }

    /// Remembers why a removal that the user or a chat asked for failed.
    pub fn finish_request(&self, project: &Path, name: &str, problem: Option<String>) {
        self.note(project, name, |row| (row.busy, row.problem) = (false, problem));
    }

    /// The last search for build folders of every project.
    #[must_use]
    pub fn cleanings(&self) -> Vec<(PathBuf, Cleaning)> {
        lock(&self.0.cleaning).iter().map(|(project, cleaning)| (project.clone(), cleaning.clone())).collect()
    }

    #[must_use]
    pub fn cleaning(&self, project: &Path) -> Cleaning {
        lock(&self.0.cleaning).get(project).cloned().unwrap_or_default()
    }

    /// Starts to look for build folders that are older than `days` in another
    /// thread, and deletes them if `remove` is set.
    pub fn clean(&self, project: &Path, days: u64, remove: bool) {
        let started = Cleaning { busy: true, days, removed: remove, ..Default::default() };
        let previous = lock(&self.0.cleaning).insert(project.to_owned(), started.clone());
        if previous.as_ref().is_some_and(|previous| previous.busy) {
            // One search at a time. The running one keeps its own terms.
            lock(&self.0.cleaning).extend(previous.map(|previous| (project.to_owned(), previous)));
            return;
        }
        let (store, project) = (self.clone(), project.to_owned());
        std::thread::spawn(move || {
            let mut done = Cleaning { busy: false, ..started };
            for row in store.in_project(&project).iter().filter(|row| row.created) {
                match store.clean_one(&project, row, days, remove) {
                    Ok(folders) => done.folders.extend(folders),
                    Err(error) => done.problem = Some(format!("{}: {error}", row.name)),
                }
            }
            lock(&store.0.cleaning).insert(project, done);
        });
    }

    fn clean_one(
        &self,
        project: &Path,
        row: &Worktree,
        days: u64,
        remove: bool,
    ) -> Result<Vec<BuildFolder>, String> {
        let _git = lock(&self.0.git);
        let path = self.path(project, &row.name)?;
        if !path.is_dir() || in_use(&path) {
            return Ok(Vec::new());
        }
        if !is_ours(project, &path) {
            return Err("The repository of this worktree is not available.".into());
        }
        // Git names a folder here only if it ignores everything in it.
        let ignored = git(
            &path,
            &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"],
        )?;
        let mut found = Vec::new();
        for folder in ignored.split('\0').filter(|name| name.ends_with('/')) {
            find_build_folders(&path.join(folder), 3, &mut found);
        }
        let mut old = Vec::new();
        for folder in found {
            let Some((bytes, unused_days)) = measure(&folder).filter(|(_, age)| *age >= days) else {
                continue;
            };
            if remove {
                std::fs::remove_dir_all(&folder)
                    .map_err(|error| format!("{}: {error}", folder.display()))?;
            }
            old.push(BuildFolder { worktree: row.name.clone(), path: folder, bytes, unused_days });
        }
        Ok(old)
    }

    pub fn start_request(&self, project: &Path, name: &str) {
        self.note(project, name, |row| (row.busy, row.problem) = (true, None));
    }
}

#[must_use]
pub fn size_text(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1_000_000.0;
    if megabytes < 1000.0 {
        format!("{megabytes:.1} MB")
    } else {
        format!("{:.1} GB", megabytes / 1000.0)
    }
}

/// Whether `path` is the top of a worktree of the project's repository.
fn is_ours(project: &Path, path: &Path) -> bool {
    repository(project).is_some_and(|(_, ours)| {
        repository(path).is_some_and(|(top, common)| top == path && common == ours)
    })
}

/// Build tools mark a folder they can make again with this file and this first
/// line, see <https://bford.info/cachedir/>. Cargo does so too. The name of a
/// folder proves nothing.
fn is_build_folder(folder: &Path) -> bool {
    const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
    let tag = folder.join("CACHEDIR.TAG");
    let mut start = [0; SIGNATURE.len()];
    tag.symlink_metadata().is_ok_and(|found| found.is_file())
        && std::fs::File::open(tag).and_then(|mut file| file.read_exact(&mut start)).is_ok()
        && start == *SIGNATURE
}

fn find_build_folders(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if !folder.symlink_metadata().is_ok_and(|entry| entry.is_dir()) {
        return;
    }
    if is_build_folder(folder) {
        found.push(folder.to_owned());
    } else if depth > 0 {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            find_build_folders(&entry.path(), depth - 1, found);
        }
    }
}

/// The size of a folder and the days since the last change in it. `None` if a
/// part cannot be read or is a repository, which is no build result.
fn measure(folder: &Path) -> Option<(u64, u64)> {
    let mut bytes = 0;
    let mut newest = std::time::SystemTime::UNIX_EPOCH;
    let mut counted = std::collections::HashSet::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        newest = newest.max(folder.symlink_metadata().ok()?.modified().ok()?);
        for entry in std::fs::read_dir(folder).ok()? {
            let entry = entry.ok()?;
            if entry.file_name() == ".git" {
                return None;
            }
            let data = entry.metadata().ok()?;
            newest = newest.max(data.modified().ok()?);
            if data.is_dir() {
                folders.push(entry.path());
            } else if first_link(&data, &mut counted) {
                bytes += data.len();
            }
        }
    }
    let age = newest.elapsed().unwrap_or_default();
    Some((bytes, age.as_secs() / (24 * 60 * 60)))
}

/// Cargo links the same file into several folders.
#[cfg(unix)]
fn first_link(data: &std::fs::Metadata, counted: &mut std::collections::HashSet<(u64, u64)>) -> bool {
    use std::os::unix::fs::MetadataExt;
    data.nlink() < 2 || counted.insert((data.dev(), data.ino()))
}

#[cfg(not(unix))]
fn first_link(_: &std::fs::Metadata, _: &mut std::collections::HashSet<(u64, u64)>) -> bool {
    true
}

/// Whether a program has its working folder in `path`. Only Linux tells.
fn in_use(path: &Path) -> bool {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries
        .filter_map(|entry| std::fs::read_link(entry.path().join("cwd")).ok())
        .any(|folder| folder.starts_with(path))
}
