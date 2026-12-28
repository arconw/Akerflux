//! What changed in Git during a child's turn, for the update to its parent:
//! new commits, whether they are pushed, and uncommitted files.
//!
//! The facts are about folders. Akerflux looks at the checkout of the chat and
//! at the worktrees of the same repository that the child's tool calls name.
//! Another chat that commits in the same folder at the same time shows up too.

use super::*;
use crate::domain::{REPLY_QUOTE, TurnId};
use crate::git_diff::{path_os, run_bounded};
use std::fmt::Write as _;
use std::time::UNIX_EPOCH;

const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_COMMITS: usize = 200;
const MAX_LISTED: usize = 10;
const MAX_FOLDERS: usize = 5;
const MAX_TITLE: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Worktree {
    path: PathBuf,
    head: String,
    branch: Option<String>,
}

/// The repository when a turn began.
#[derive(Clone)]
struct Mark {
    turn: TurnId,
    /// Unix time.
    at: u64,
    heads: Vec<String>,
}

type FileState = (Vec<u8>, Option<(SystemTime, u64)>);

/// What Akerflux knows about one child's repository.
#[derive(Clone, Default)]
struct Watch {
    marks: Vec<Mark>,
    /// Uncommitted files from before the child's first turn.
    old_files: Option<HashMap<PathBuf, FileState>>,
    /// Worktrees the child has worked in.
    used: HashSet<PathBuf>,
    /// Commits the parent knows as not pushed.
    unpushed: Vec<String>,
}

/// The watches of all children. Git runs on other threads, never on the UI's.
#[derive(Default)]
pub(super) struct ChildGit {
    watches: HashMap<ThreadId, (PathBuf, Arc<Mutex<Watch>>)>,
}

/// Collects the facts about finished turns, also from another thread.
pub(super) struct GitLookup {
    watch: Arc<Mutex<Watch>>,
    workspace: PathBuf,
    from: TurnId,
    turn: TurnId,
    /// The tool calls of those turns, to find the worktrees in use.
    calls: String,
}

impl ChildGit {
    pub(super) fn forget(&mut self, child: ThreadId) {
        self.watches.remove(&child);
    }

    /// Notes the state of the repository at the start of a turn.
    pub(super) fn begin(&mut self, thread: &Thread, turn: TurnId) {
        let entry = self
            .watches
            .entry(thread.id)
            .or_insert_with(|| (thread.folder().to_owned(), Arc::default()));
        if entry.0 != thread.folder() {
            *entry = (thread.folder().to_owned(), Arc::default());
        }
        let (workspace, watch) = (entry.0.clone(), Arc::clone(&entry.1));
        thread::spawn(move || {
            let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let Some(worktrees) = worktrees(&workspace) else {
                return;
            };
            let first = lock(&watch).old_files.is_none();
            let files = first
                .then(|| own_checkout(&worktrees, &workspace))
                .flatten()
                .map(|own| uncommitted(&own.path));
            let mut watch = lock(&watch);
            if first {
                watch.old_files = Some(files.unwrap_or_default());
            }
            watch.marks.push(Mark {
                turn,
                at,
                heads: worktrees.into_iter().map(|worktree| worktree.head).collect(),
            });
        });
    }

    /// Prepares the facts about the turns `from` to `turn`, or `None` when no
    /// turn of this child was noted.
    pub(super) fn lookup(&self, thread: &Thread, from: TurnId, turn: TurnId) -> Option<GitLookup> {
        let (workspace, watch) = self.watches.get(&thread.id)?;
        let mut calls = String::new();
        for message in &thread.messages {
            if let Some(tool) = &message.tool
                && message.turn.is_some_and(|turn| turn >= from)
            {
                calls.push_str(&tool.title);
                calls.push('\n');
                calls.push_str(tool.raw_input.as_deref().unwrap_or_default());
                calls.push('\n');
            }
        }
        Some(GitLookup {
            watch: Arc::clone(watch),
            workspace: workspace.clone(),
            from,
            turn,
            calls,
        })
    }
}

fn lock(watch: &Mutex<Watch>) -> std::sync::MutexGuard<'_, Watch> {
    watch.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn git(folder: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut all = vec![OsString::from("-C"), folder.into()];
    all.extend(args.iter().map(OsString::from));
    run_bounded(&all, MAX_OUTPUT).ok().map(|(output, _)| output)
}

fn git_lines(folder: &Path, args: &[&str]) -> Option<Vec<String>> {
    let output = String::from_utf8_lossy(&git(folder, args)?).into_owned();
    Some(output.lines().map(str::to_owned).collect())
}

/// The checkouts of the repository. Empty and missing ones are left out.
fn worktrees(folder: &Path) -> Option<Vec<Worktree>> {
    let output = git(folder, &["worktree", "list", "--porcelain"])?;
    Some(parse_worktrees(&output))
}

fn parse_worktrees(listing: &[u8]) -> Vec<Worktree> {
    let mut found = Vec::new();
    let mut current: Option<Worktree> = None;
    for line in listing.split(|byte| *byte == b'\n') {
        let text = String::from_utf8_lossy(line);
        if let Some(path) = line.strip_prefix(b"worktree ") {
            current = Some(Worktree {
                path: path_os(path).into(),
                head: String::new(),
                branch: None,
            });
        } else if line.is_empty() {
            found.extend(current.take().filter(|worktree| !worktree.head.is_empty()));
        } else if text == "bare" || text.starts_with("prunable") {
            current = None;
        } else if let Some(worktree) = &mut current {
            if let Some(head) = text.strip_prefix("HEAD ") {
                // A branch without a commit has a head of zeros.
                if head.bytes().any(|byte| byte != b'0') {
                    worktree.head = head.to_owned();
                }
            } else if let Some(branch) = text.strip_prefix("branch ") {
                worktree.branch =
                    Some(branch.strip_prefix("refs/heads/").unwrap_or(branch).to_owned());
            }
        }
    }
    found
}

fn own_checkout<'a>(worktrees: &'a [Worktree], workspace: &Path) -> Option<&'a Worktree> {
    let workspace = workspace.canonicalize().ok()?;
    worktrees
        .iter()
        .filter(|worktree| workspace.starts_with(&worktree.path))
        .max_by_key(|worktree| worktree.path.components().count())
}

/// Uncommitted files with what tells a later change of the same file apart.
fn uncommitted(folder: &Path) -> HashMap<PathBuf, FileState> {
    let output = git(folder, &["status", "--porcelain=v1", "-z", "--no-renames"]);
    output
        .unwrap_or_default()
        .split(|byte| *byte == 0)
        .filter(|entry| entry.len() > 3)
        .map(|entry| {
            let path = PathBuf::from(path_os(&entry[3..]));
            let state = std::fs::symlink_metadata(folder.join(&path))
                .ok()
                .and_then(|data| Some((data.modified().ok()?, data.len())));
            (path, (entry[..2].to_vec(), state))
        })
        .collect()
}

/// Whether tool calls name a folder, in full or from the home folder on.
fn names_folder(calls: &str, folder: &Path, home: Option<&Path>) -> bool {
    let short = home
        .and_then(|home| folder.strip_prefix(home).ok())
        .filter(|rest| rest.components().count() > 0)
        .map(|rest| format!("/{}", rest.display()));
    [Some(folder.display().to_string()), short].into_iter().flatten().any(|name| {
        calls.match_indices(&name).any(|(start, _)| {
            calls[start + name.len()..]
                .chars()
                .next()
                .is_none_or(|next| !(next.is_alphanumeric() || matches!(next, '-' | '_' | '.')))
        })
    })
}

fn count(number: usize, thing: &str) -> String {
    format!("{number} {thing}{}", if number == 1 { "" } else { "s" })
}

fn one_line(text: &str) -> String {
    let mut line = text
        .chars()
        .filter(|letter| !letter.is_control())
        .take(MAX_TITLE + 1)
        .collect::<String>();
    if line.chars().count() > MAX_TITLE {
        line.pop();
        line.push('…');
    }
    line
}

impl GitLookup {
    /// The lines for the update. Empty when there is nothing to report.
    /// `told` says whether the parent gets them now. If not, the next turn
    /// reports the same commits again.
    pub(super) fn run(&self, told: bool) -> String {
        let known = lock(&self.watch).clone();
        let Some(mark) = known
            .marks
            .iter()
            .filter(|mark| (self.from..=self.turn).contains(&mark.turn))
            .min_by_key(|mark| mark.turn) else {
            return String::new();
        };
        let Some(worktrees) = worktrees(&self.workspace) else {
            return String::new();
        };
        let own = own_checkout(&worktrees, &self.workspace).map(|own| own.path.clone());
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut used = known.used.clone();
        used.extend(
            worktrees
                .iter()
                .filter(|tree| names_folder(&self.calls, &tree.path, home.as_deref()))
                .map(|tree| tree.path.clone()),
        );
        let remote = git_lines(&self.workspace, &["remote"]).is_some_and(|names| !names.is_empty());

        let mut lines = String::new();
        let mut listed = HashSet::new();
        let mut unpushed = Vec::new();
        // The worktrees first: a commit that also reached the checkout of the
        // chat is named where it was made.
        let (first, last): (Vec<_>, Vec<_>) = worktrees
            .iter()
            .filter(|tree| used.contains(&tree.path) || Some(&tree.path) == own.as_ref())
            .partition(|tree| Some(&tree.path) != own.as_ref());
        for tree in first.into_iter().take(MAX_FOLDERS).chain(last) {
            let is_own = Some(&tree.path) == own.as_ref();
            let mut commits = new_commits(tree, mark);
            commits.retain(|(id, _)| listed.insert(id.clone()));
            let waiting = if remote { not_pushed(&tree.path, commits.iter().map(|(id, _)| id)) } else { HashSet::new() };
            let mut files = uncommitted(&tree.path);
            if is_own && let Some(old) = &known.old_files {
                files.retain(|path, state| old.get(path) != Some(state));
            }
            unpushed.extend(commits.iter().map(|(id, _)| id).filter(|id| waiting.contains(*id)).cloned());
            describe_folder(&mut lines, tree, is_own, &commits, remote.then_some(waiting.len()), files);
        }

        let still = not_pushed(&self.workspace, known.unpushed.iter());
        let (kept, pushed): (Vec<_>, Vec<_>) = known
            .unpushed
            .iter()
            .filter(|id| !listed.contains(*id))
            .cloned()
            .partition(|id| still.contains(id));
        if !pushed.is_empty() {
            let _ = write!(lines, "\n  Git: {} from before now pushed.", count(pushed.len(), "commit"));
        }

        let mut watch = lock(&self.watch);
        watch.used = used;
        watch.unpushed = kept;
        watch.unpushed.extend(unpushed);
        let excess = watch.unpushed.len().saturating_sub(MAX_COMMITS);
        watch.unpushed.drain(..excess);
        if told {
            watch.marks.retain(|mark| mark.turn > self.turn);
        }
        lines
    }
}

/// Uses this checkout's HEAD reflog to distinguish commits made here from
/// commits that arrived by fetch, merge, or fast-forward.
fn new_commits(tree: &Worktree, mark: &Mark) -> Vec<(String, String)> {
    let since = format!("--since=@{} +0000", mark.at);
    let Some(reflog) = git(&tree.path, &[
        "reflog", "show", "-z", &since, "--format=%H%x00%gs%x00%at%x00%ae%x00%an%x00%B", "HEAD",
    ]) else {
        return Vec::new();
    };
    let reflog = String::from_utf8_lossy(&reflog);
    let entries = reflog.split_terminator('\0').collect::<Vec<_>>();
    let mut created = HashMap::new();
    let mut replayed = Vec::new();
    for entry in entries.chunks_exact(6) {
        let [id, action, date, email, author, message] = entry else { continue };
        let action = action.split_once(": ").map_or(*action, |(action, _)| action);
        let identity = (date, email, author, message);
        if matches!(action, "commit" | "commit (initial)" | "commit (amend)") {
            created.insert(*id, identity);
        } else if action.starts_with("rebase ") || action.starts_with("pull ") {
            if action.ends_with(" (pick)") || action.ends_with(" (continue)") {
                replayed.push((*id, identity));
            }
        }
    }

    let mut local = created.keys().copied().collect::<HashSet<_>>();
    if !local.is_empty() && !replayed.is_empty() {
        // A rebase changes the hash and committer, preserving the author and
        // message. Only replay commits that were created here after the mark.
        let mut args = vec!["rev-list", "--no-walk"];
        args.extend(local.iter().copied());
        args.push("--not");
        args.extend(mark.heads.iter().map(String::as_str));
        let originals = git_lines(&tree.path, &args).unwrap_or_default();
        let identities = originals.iter().filter_map(|id| created.get(id.as_str())).collect::<HashSet<_>>();
        local.extend(replayed.into_iter().filter_map(|(id, identity)| identities.contains(&identity).then_some(id)));
    }
    if local.is_empty() {
        return Vec::new();
    }

    let mut args = vec!["log", "--format=%H %s", &tree.head, "--not"];
    args.extend(mark.heads.iter().map(String::as_str));
    git_lines(&tree.path, &args)
        .unwrap_or_default()
        .iter()
        .filter_map(|line| line.split_once(' '))
        .filter(|(id, _)| local.contains(id))
        .take(MAX_COMMITS)
        .map(|(id, title)| (id.to_owned(), one_line(title)))
        .collect()
}

/// Those of `commits` that no remote branch contains, as far as the last fetch
/// or push knows.
fn not_pushed<'a>(folder: &Path, commits: impl Iterator<Item = &'a String>) -> HashSet<String> {
    let commits = commits.collect::<Vec<_>>();
    if commits.is_empty() {
        return HashSet::new();
    }
    let mut args = vec!["rev-list"];
    args.extend(commits.iter().map(|id| id.as_str()));
    args.extend(["--not", "--remotes"]);
    let missing = git_lines(folder, &args).unwrap_or_default().into_iter().collect::<HashSet<_>>();
    commits.into_iter().filter(|id| missing.contains(*id)).cloned().collect()
}

/// `waiting` is the number of commits that are not pushed, or `None` without a
/// remote.
fn describe_folder(
    lines: &mut String,
    tree: &Worktree,
    is_own: bool,
    commits: &[(String, String)],
    waiting: Option<usize>,
    files: HashMap<PathBuf, FileState>,
) {
    if commits.is_empty() && files.is_empty() {
        return;
    }
    let mut parts = Vec::new();
    if !commits.is_empty() {
        let pushed = match waiting {
            None => "the repository has no remote".to_owned(),
            Some(0) => "pushed".to_owned(),
            Some(waiting) if waiting == commits.len() => "not pushed".to_owned(),
            Some(waiting) => format!("{waiting} not pushed"),
        };
        let more = if commits.len() == MAX_COMMITS { "at least " } else { "" };
        parts.push(format!("{more}{} created here, {pushed}", count(commits.len(), "commit")));
    }
    if !files.is_empty() {
        parts.push(count(files.len(), "uncommitted file"));
    }
    let branch = tree
        .branch
        .as_ref()
        .map_or_else(|| "detached HEAD".to_owned(), |branch| format!("branch {branch}"));
    let place = if is_own {
        String::new()
    } else {
        format!(" in {}", tree.path.display().to_string().replace(char::is_control, "?"))
    };
    let _ = write!(lines, "\n  Git, {branch}{place}: {}.", parts.join("; "));
    // Titles and file names are the child's words, so they are quoted.
    for (id, title) in commits.iter().take(MAX_LISTED) {
        let _ = write!(lines, "\n{REPLY_QUOTE}{} {title}", &id[..id.len().min(9)]);
    }
    if commits.len() > MAX_LISTED {
        let _ = write!(lines, "\n{REPLY_QUOTE}{} more", commits.len() - MAX_LISTED);
    }
    if !files.is_empty() {
        let mut names = files.keys().map(|path| one_line(&path.display().to_string())).collect::<Vec<_>>();
        names.sort();
        let more = names.len().saturating_sub(MAX_LISTED);
        names.truncate(MAX_LISTED);
        if more > 0 {
            names.push(format!("{more} more"));
        }
        let _ = write!(lines, "\n{REPLY_QUOTE}uncommitted: {}", names.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_diff::command;

    struct Repository {
        _scratch: tempfile::TempDir,
        folder: PathBuf,
        thread: Thread,
        ids: crate::domain::IdGenerator,
        git: ChildGit,
    }

    fn run(folder: &Path, args: &[&str]) {
        let output = command(folder)
            .args(["-c", "user.name=You", "-c", "user.email=you@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    fn commit(folder: &Path, file: &str, title: &str) {
        std::fs::write(folder.join(file), title).unwrap();
        run(folder, &["add", file]);
        run(folder, &["commit", "-q", "-m", title]);
    }

    impl Repository {
        /// A repository with one pushed commit from long ago and one file that
        /// was changed before the child came.
        fn new() -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path().canonicalize().unwrap();
            let folder = root.join("app");
            run(&root, &["init", "-q", "--bare", "remote.git"]);
            run(&root, &["init", "-q", "app"]);
            commit(&folder, "first.txt", "First");
            run(&folder, &["remote", "add", "origin", "../remote.git"]);
            run(&folder, &["push", "-q", "origin", "main"]);
            std::fs::write(folder.join("notes.txt"), "mine").unwrap();
            let mut ids = crate::domain::IdGenerator::default();
            let thread = Thread::new(ids.thread(), "Child", folder.clone(), AgentId::Codex);
            Self { _scratch: scratch, folder, thread, ids, git: ChildGit::default() }
        }

        /// Runs one turn that does `work` and names `call` in a tool call.
        fn turn(&mut self, call: &str, work: impl FnOnce(&Path)) -> TurnId {
            self.thread.send(&mut self.ids, "work");
            let ticket = self.thread.active_ticket().unwrap();
            self.git.begin(&self.thread, ticket.turn);
            let watch = Arc::clone(&self.git.watches[&self.thread.id].1);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !lock(&watch).marks.iter().any(|mark| mark.turn == ticket.turn) {
                assert!(Instant::now() < deadline, "the start was not noted");
                thread::sleep(Duration::from_millis(5));
            }
            work(&self.folder);
            let update = crate::domain::ToolUpdate {
                title: Some("Shell".into()),
                status: None,
                text: None,
                raw_input: Some(call.into()),
                raw_output: None,
            };
            self.thread.apply_tool(&mut self.ids, ticket, "tool", update);
            self.thread.finish_turn(&mut self.ids, ticket, TurnOutcome::Completed);
            ticket.turn
        }

        fn facts(&self, from: TurnId, turn: TurnId, told: bool) -> String {
            self.git.lookup(&self.thread, from, turn).expect("a noted turn").run(told)
        }
    }

    #[test]
    fn a_turn_reports_its_commits_and_files_and_nothing_older() {
        let mut repository = Repository::new();
        let turn = repository.turn("ls", |_| {});
        assert_eq!(repository.facts(turn, turn, true), "", "nothing happened");

        let turn = repository.turn("git commit", |folder| {
            commit(folder, "second.txt", "Second");
            std::fs::write(folder.join("draft.txt"), "draft").unwrap();
        });
        let facts = repository.facts(turn, turn, true);
        let lines = facts.lines().collect::<Vec<_>>();
        assert_eq!(lines[1], "  Git, branch main: 1 commit created here, not pushed; 1 uncommitted file.");
        assert!(lines[2].starts_with("  > ") && lines[2].ends_with(" Second"), "{facts}");
        assert_eq!(lines[3], "  > uncommitted: draft.txt");
        assert_eq!(lines.len(), 4, "{facts}");

        let turn = repository.turn("git push", |folder| {
            run(folder, &["push", "-q", "origin", "main"]);
            std::fs::remove_file(folder.join("draft.txt")).unwrap();
            std::fs::write(folder.join("notes.txt"), "changed by the child").unwrap();
        });
        let facts = repository.facts(turn, turn, true);
        assert!(facts.contains("Git, branch main: 1 uncommitted file."), "{facts}");
        assert!(facts.contains("uncommitted: notes.txt"), "{facts}");
        assert!(facts.ends_with("Git: 1 commit from before now pushed."), "{facts}");
    }

    #[test]
    fn a_turn_the_parent_did_not_hear_of_is_reported_with_the_next_one() {
        let mut repository = Repository::new();
        let first = repository.turn("git commit", |folder| commit(folder, "second.txt", "Second"));
        repository.facts(first, first, false);
        let second = repository.turn("git push", |folder| {
            commit(folder, "third.txt", "Third");
            run(folder, &["push", "-q", "origin", "main"]);
        });
        let facts = repository.facts(first, second, true);
        assert!(facts.contains("Git, branch main: 2 commits created here, pushed."), "{facts}");
        assert!(!facts.contains("from before"), "{facts}");
    }

    #[test]
    fn new_history_from_another_checkout_is_excluded_after_rebase_or_merge() {
        for rebase in [true, false] {
            let mut repository = Repository::new();
            let remote_work = repository.folder.with_file_name("other-checkout");
            run(&repository.folder, &["worktree", "add", "-q", "-b", "other", "../other-checkout"]);
            let turn = repository.turn("git commit", |folder| {
                commit(folder, "local.txt", "Local work");
                commit(&remote_work, "upstream.txt", "Upstream work");
                commit(&remote_work, "more.txt", "More upstream work");
                if rebase {
                    run(folder, &["rebase", "other"]);
                } else {
                    run(folder, &["merge", "--no-edit", "other"]);
                }
            });
            let facts = repository.facts(turn, turn, true);
            assert!(facts.contains("1 commit created here, not pushed"), "{facts}");
            assert!(facts.contains("Local work"), "{facts}");
            assert!(!facts.contains("upstream work"), "{facts}");
        }
    }

    #[test]
    fn only_worktrees_that_the_child_names_are_reported() {
        let mut repository = Repository::new();
        let root = repository.folder.parent().unwrap().to_owned();
        let (named, other) = (root.join("app-fix"), root.join("app-fix-2"));
        let turn = repository.turn(&format!("cd {} && make", named.display()), |folder| {
            run(folder, &["worktree", "add", "-q", "-b", "fix", "../app-fix"]);
            run(folder, &["worktree", "add", "-q", "-b", "other", "../app-fix-2"]);
            commit(&named, "fix.txt", "Fix");
            commit(&other, "other.txt", "Other");
        });
        let facts = repository.facts(turn, turn, true);
        let place = format!("Git, branch fix in {}: 1 commit created here, not pushed.", named.display());
        assert!(facts.contains(&place), "{facts}");
        assert!(!facts.contains("Other"), "{facts}");

        let turn = repository.turn("make", |_| std::fs::write(named.join("new.txt"), "x").unwrap());
        let facts = repository.facts(turn, turn, true);
        assert!(facts.contains("branch fix in") && facts.contains("uncommitted: new.txt"), "{facts}");
    }

    #[test]
    fn a_folder_without_a_repository_has_no_facts() {
        let mut repository = Repository::new();
        repository.thread.workspace = std::env::temp_dir();
        repository.thread.send(&mut repository.ids, "work");
        let turn = repository.thread.active_ticket().unwrap().turn;
        repository.git.begin(&repository.thread, turn);
        assert_eq!(repository.facts(turn, turn, true), "");
    }

    #[test]
    fn home_paths_name_a_worktree_and_longer_names_do_not() {
        let home = Some(Path::new("/home/you"));
        let folder = Path::new("/home/you/src/app");
        for call in ["cd /home/you/src/app", "cd ~/src/app && ls", "\"$HOME/src/app/x\""] {
            assert!(names_folder(call, folder, home), "{call}");
        }
        for call in ["cd /home/you/src/app-2", "cd ~/src", "cat src/app/x"] {
            assert!(!names_folder(call, folder, home), "{call}");
        }
    }
}
