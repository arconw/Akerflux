//! Worktrees that Akerflux makes for subagents. Every repository here is new
//! and in a temporary folder, so no test can reach a real worktree.

use crate::agent_tooling::Setup;
use crate::support::scratch;
use akerflux::api::Profile;
use akerflux::app::Controller;
use akerflux::domain::ThreadId;
use akerflux::ui::{AppBridge, AppWindow, ProjectSettingsModel};
use akerflux::worktrees::{Candidate, ChatWorktree, Removal, Worktrees};
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

pub fn git(folder: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.arg("-C").arg(folder).args(["-c", "user.name=T", "-c", "user.email=t@example.com"]);
    command.args(["-c", "commit.gpgsign=false"]).args(args);
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn repository(folder: &Path) {
    fs::create_dir_all(folder).unwrap();
    git(folder, &["init", "-q", "-b", "main"]);
    fs::write(folder.join("file.txt"), "one\n").unwrap();
    fs::write(folder.join(".gitignore"), "target/\nnotes.local\n").unwrap();
    git(folder, &["add", "."]);
    git(folder, &["commit", "-q", "-m", "First"]);
}

fn commit(folder: &Path, name: &str) {
    fs::write(folder.join(name), name).unwrap();
    git(folder, &["add", "."]);
    git(folder, &["commit", "-q", "-m", name]);
}

struct Bench {
    root: tempfile::TempDir,
    project: PathBuf,
    store: Worktrees,
}

impl Bench {
    fn new() -> Self {
        let root = scratch();
        let project = root.path().join("project");
        repository(&project);
        let store = Worktrees::open(&root.path().join("p")).unwrap();
        Self { root, project, store }
    }

    fn reserve(&self, name: &str, chat: u64) -> Result<ChatWorktree, String> {
        self.store.reserve(&self.project, &self.project, name, ThreadId::new(chat), |_| true)
    }

    fn make(&self, name: &str, chat: u64) -> PathBuf {
        let own = self.reserve(name, chat).unwrap();
        self.store.create(&own).unwrap();
        own.folder
    }

    fn deleted(&self, name: &str, chat: u64) -> Candidate {
        Candidate {
            project: self.project.clone(),
            name: name.into(),
            chat: ThreadId::new(chat),
            chat_exists: false,
        }
    }

    fn status(&self, name: &str) -> String {
        let rows = self.store.in_project(&self.project);
        rows.iter().find(|row| row.name == name).map(|row| row.status()).unwrap_or_default()
    }

    fn branches(&self) -> String {
        git(&self.project, &["for-each-ref", "--format=%(refname:short)", "refs/heads"])
    }

    fn clean(&self, days: u64, remove: bool) -> akerflux::worktrees::Cleaning {
        self.store.clean(&self.project, days, remove);
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.store.cleaning(&self.project).busy {
            assert!(Instant::now() < deadline, "the search did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        self.store.cleaning(&self.project)
    }
}

#[test]
fn a_merged_and_clean_worktree_goes_away_with_its_chat() {
    let bench = Bench::new();
    let folder = bench.make("parser", 1);
    assert_eq!(folder, bench.root.path().canonicalize().unwrap().join("p/project/w/parser"));
    assert_eq!(git(&folder, &["branch", "--show-current"]), "parser");
    commit(&folder, "work.txt");
    git(&bench.project, &["merge", "-q", "--no-ff", "-m", "Merge", "parser"]);
    let existing = Candidate { chat_exists: true, ..bench.deleted("parser", 1) };
    assert_eq!(bench.store.check(&existing), Removal::Done);
    assert!(folder.exists(), "it stays while its chat exists");
    assert_eq!(bench.status("parser"), "merged, clean");
    assert_eq!(bench.store.check(&bench.deleted("parser", 1)), Removal::Done);
    assert!(!folder.exists());
    assert_eq!(bench.branches(), "main");
    assert!(bench.store.in_project(&bench.project).is_empty());
    assert!(bench.project.join("work.txt").exists());
}

#[test]
fn work_that_would_be_lost_stays_until_the_user_accepts_exactly_that_loss() {
    let bench = Bench::new();
    let folder = bench.make("lexer", 1);
    commit(&folder, "work.txt");
    fs::write(folder.join("new.txt"), "not committed").unwrap();
    let gone = bench.deleted("lexer", 1);
    bench.store.check(&gone);
    assert!(folder.join("new.txt").exists());
    assert_eq!(bench.status("lexer"), "1 commit not merged, 1 changed file");
    let refused = bench.store.remove(&gone, None).unwrap_err();
    assert!(refused.contains("Only the user"), "{refused}");
    assert!(bench.store.remove(&gone, Some("")).is_err(), "an empty answer accepts nothing");

    let risk = |bench: &Bench| bench.store.in_project(&bench.project)[0].risk().to_owned();
    let shown = risk(&bench);
    commit(&folder, "later.txt");
    let changed = bench.store.remove(&gone, Some(&shown)).unwrap_err();
    assert!(changed.contains("has changed"), "{changed}");
    assert!(folder.join("later.txt").exists());

    let shown = risk(&bench);
    assert_eq!(bench.store.remove(&gone, Some(&shown)), Ok(Removal::Done));
    assert!(!folder.exists());
    assert_eq!(bench.branches(), "main");
}

#[test]
fn a_dirty_file_an_untracked_file_and_a_detached_commit_each_keep_a_worktree() {
    let bench = Bench::new();
    let dirty = bench.make("dirty", 1);
    fs::write(dirty.join("file.txt"), "two\n").unwrap();
    let untracked = bench.make("untracked", 2);
    fs::write(untracked.join("idea.txt"), "x").unwrap();
    let detached = bench.make("detached", 3);
    git(&detached, &["checkout", "-q", "--detach"]);
    commit(&detached, "lost.txt");
    let left = bench.make("left", 4);
    commit(&left, "on-branch.txt");
    git(&left, &["checkout", "-q", "--detach", "main"]);
    for (name, chat) in [("dirty", 1), ("untracked", 2), ("detached", 3), ("left", 4)] {
        bench.store.check(&bench.deleted(name, chat));
        assert!(bench.store.remove(&bench.deleted(name, chat), None).is_err(), "{name}");
    }
    for folder in [dirty, untracked, detached, left] {
        assert!(folder.exists(), "{}", folder.display());
    }
}

#[test]
fn work_that_only_the_upstream_has_counts_as_merged() {
    let bench = Bench::new();
    let origin = bench.root.path().join("origin.git");
    git(bench.root.path(), &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    git(&bench.project, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&bench.project, &["push", "-q", "-u", "origin", "main"]);
    let folder = bench.make("parser", 1);
    commit(&folder, "work.txt");
    bench.store.check(&bench.deleted("parser", 1));
    assert!(folder.exists(), "not pushed yet");
    git(&folder, &["push", "-q", "origin", "HEAD:main"]);
    bench.store.check(&bench.deleted("parser", 1));
    assert!(!folder.exists(), "{}", bench.status("parser"));
}

#[test]
fn worktrees_and_branches_made_by_hand_are_never_touched() {
    let bench = Bench::new();
    let hand = bench.root.path().join("hand");
    git(&bench.project, &["worktree", "add", "-q", "-b", "hand", hand.to_str().unwrap()]);
    git(&bench.project, &["branch", "taken"]);
    let missing = bench.root.path().join("missing");
    git(&bench.project, &["worktree", "add", "-q", "-b", "missing", missing.to_str().unwrap()]);
    fs::remove_dir_all(&missing).unwrap();
    build_folder(&hand.join("target"), 40);
    let before = git(&bench.project, &["worktree", "list", "--porcelain"]);

    let own = bench.reserve("taken", 1).unwrap();
    let refused = bench.store.create(&own).unwrap_err();
    assert!(refused.contains("already exists"), "{refused}");
    assert_eq!(bench.store.check(&bench.deleted("taken", 1)), Removal::Done);
    assert!(bench.store.remove(&bench.deleted("hand", 1), None).is_err());
    let folder = bench.make("mine", 2);
    bench.store.check(&bench.deleted("mine", 2));
    assert!(!folder.exists());
    assert!(bench.clean(1, true).folders.is_empty());

    assert_eq!(git(&bench.project, &["worktree", "list", "--porcelain"]), before);
    assert_eq!(bench.branches(), "hand\nmain\nmissing\ntaken");
    assert!(hand.join("target/CACHEDIR.TAG").exists());
}

#[test]
fn a_folder_that_somebody_put_there_is_not_ours() {
    let bench = Bench::new();
    let own = bench.reserve("parser", 1).unwrap();
    fs::create_dir_all(&own.folder).unwrap();
    fs::write(own.folder.join("precious"), "x").unwrap();
    assert!(bench.store.create(&own).is_err());
    bench.store.check(&bench.deleted("parser", 1));
    assert!(own.folder.join("precious").exists());

    // Another repository in place of ours.
    let folder = bench.make("other", 2);
    let aside = bench.root.path().join("aside");
    fs::rename(&folder, &aside).unwrap();
    repository(&folder);
    let gone = bench.deleted("other", 2);
    bench.store.check(&gone);
    assert!(bench.store.remove(&gone, None).is_err());
    assert!(folder.join("file.txt").exists());
}

#[test]
fn a_worktree_with_a_program_in_it_is_left_alone() {
    let bench = Bench::new();
    let folder = bench.make("busy", 1);
    let mut program = Command::new("sleep").arg("60").current_dir(&folder).spawn().unwrap();
    let result = bench.store.remove(&bench.deleted("busy", 1), None);
    program.kill().unwrap();
    program.wait().unwrap();
    if cfg!(target_os = "linux") {
        assert_eq!(result, Ok(Removal::InUse));
        assert!(folder.exists());
        assert_eq!(bench.store.remove(&bench.deleted("busy", 1), None), Ok(Removal::Done));
    }
}

#[test]
fn a_new_chat_takes_over_an_abandoned_worktree_and_the_list_survives_a_restart() {
    let bench = Bench::new();
    let folder = bench.make("parser", 1);
    commit(&folder, "work.txt");
    let taken = bench.reserve("parser", 2).unwrap_err();
    assert!(taken.contains("already works"), "{taken}");
    let next = Worktrees::open(&bench.root.path().join("p")).unwrap();
    let new = ThreadId::new(2);
    let own = next.reserve(&bench.project, &bench.project, "parser", new, |_| false).unwrap();
    next.create(&own).unwrap();
    assert!(own.folder.join("work.txt").exists());
    let old = next.remove(&bench.deleted("parser", 1), None).unwrap_err();
    assert!(old.contains("another chat"), "{old}");
    for bad in ["", "Parser", "../x", "-x", "a/b", "a.lock", &"x".repeat(25)] {
        assert!(bench.reserve(bad, 3).is_err(), "{bad:?}");
    }
}

/// A folder as Cargo writes it, last changed some days ago.
fn build_folder(folder: &Path, days: u64) {
    fs::create_dir_all(folder.join("debug")).unwrap();
    fs::write(folder.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    fs::write(folder.join("debug/app"), vec![0; 5000]).unwrap();
    age(folder, days);
}

fn age(path: &Path, days: u64) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            age(&entry.unwrap().path(), days);
        }
    }
    let time = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60 + 60);
    fs::File::open(path).unwrap().set_modified(time).unwrap();
}

#[test]
fn old_build_folders_are_found_by_content_and_only_listed_by_default() {
    let bench = Bench::new();
    let folder = bench.make("parser", 1);
    build_folder(&folder.join("target"), 20);
    build_folder(&folder.join("tool/target"), 3);
    // The name alone means nothing.
    let plain = folder.join("docs/target");
    fs::create_dir_all(&plain).unwrap();
    fs::write(plain.join("measurements"), "kept nowhere else").unwrap();
    age(&plain, 90);
    // A tagged folder that Git does not ignore can hold work.
    build_folder(&folder.join("cache"), 90);
    // Neither can one with a repository in it be built again.
    let nested = folder.join("sub/target");
    build_folder(&nested, 90);
    fs::create_dir(nested.join(".git")).unwrap();
    age(&nested, 90);

    let found = bench.clean(14, false);
    let paths = |found: &akerflux::worktrees::Cleaning| {
        found.folders.iter().map(|row| row.path.clone()).collect::<Vec<_>>()
    };
    assert_eq!(paths(&found), [folder.join("target")], "{found:?}");
    assert_eq!(found.folders[0].unused_days, 20);
    assert!(found.folders[0].bytes >= 5000 && !found.removed);
    assert!(folder.join("target/debug/app").exists(), "only shown");

    let removed = bench.clean(14, true);
    assert_eq!(paths(&removed), [folder.join("target")]);
    assert!(removed.removed && !folder.join("target").exists());
    for kept in ["tool/target", "docs/target", "cache", "sub/target", "file.txt"] {
        assert!(folder.join(kept).exists(), "{kept}");
    }
}

#[test]
fn a_link_in_place_of_a_build_folder_is_not_followed() {
    let bench = Bench::new();
    let folder = bench.make("parser", 1);
    let outside = bench.root.path().join("outside");
    build_folder(&outside, 90);
    fs::write(folder.join(".gitignore"), "target\n").unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("target")).unwrap();
    assert!(bench.clean(1, true).folders.is_empty());
    assert!(outside.join("debug/app").exists());
}

#[test]
fn an_agent_gets_works_in_and_cleans_up_a_worktree() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    repository(&project);
    let lead = setup.chat(&project);
    setup.owner("worktrees.protect", json!({"workspace": project, "on": false}));
    let made = setup.af(lead, &["new", "codex", "Parser", "--worktree", "parser", "Fix it"]).ok();
    let id = made.split('\t').next().unwrap().to_owned();
    let folder = setup.profile.canonicalize().unwrap().join("p/project/w/parser");
    assert!(made.contains(&format!("worktree parser\tbranch parser\t{}", folder.display())), "{made}");
    setup.af(lead, &["wait", &id]).ok();
    let child = id.parse().unwrap();
    let first = setup.prompts(child).remove(0);
    assert!(first.contains("on the branch `parser`"), "{first}");
    let cwd = setup.controller.thread(ThreadId::new(child)).unwrap().folder().to_owned();
    assert_eq!(cwd, folder);
    let guide = setup.af(lead, &["skill", "show", "subagents"]).ok();
    assert!(guide.contains("- parser, merged, clean") || guide.contains("- parser, not checked"), "{guide}");

    commit(&folder, "work.txt");
    let listed = setup.af(lead, &["worktree"]).ok();
    assert!(listed.starts_with(&format!("parser\t1 commit not merged\t#{id} Parser\t")), "{listed}");
    let refused = setup.af(lead, &["worktree", "rm", "parser"]);
    assert_ne!(refused.code, Some(0));
    assert!(refused.err.contains("Only the user"), "{}", refused.err);
    assert!(folder.join("work.txt").exists());

    let removed = setup.af(lead, &["rm", &id]).ok();
    assert!(removed.contains("deleted\tworktree parser goes away once"), "{removed}");
    let listed = setup.af(lead, &["worktree"]).ok();
    assert!(listed.contains("chat deleted"), "{listed}");
    git(&project, &["merge", "-q", "parser"]);
    setup.af(lead, &["worktree"]).ok();
    setup.until("the merged worktree to go", |_| !folder.exists());
    assert_eq!(git(&project, &["branch", "--list", "parser"]), "");
}

#[test]
fn only_the_user_can_throw_work_away() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    repository(&project);
    let lead = setup.chat(&project);
    setup.owner("worktrees.protect", json!({"workspace": project, "on": false}));
    let made = setup.af(lead, &["new", "codex", "Lexer", "--worktree", "lexer"]).ok();
    let id = made.split('\t').next().unwrap().to_owned();
    let folder = setup.profile.canonicalize().unwrap().join("p/project/w/lexer");
    commit(&folder, "work.txt");
    setup.af(lead, &["worktree"]).ok();
    let place = json!({ "workspace": project });
    let listed = setup.owner("worktrees.list", place.clone());
    let risk = listed["worktrees"][0]["risk"].as_str().unwrap().to_owned();
    let call = ["call", "worktrees.remove", &json!({ "name": "lexer", "accept": risk }).to_string()]
        .map(ToOwned::to_owned);
    let own = setup.af(lead, &call.each_ref().map(String::as_str));
    assert_ne!(own.code, Some(0), "{}", own.out);
    assert!(folder.exists());

    let mut params = place;
    (params["name"], params["accept"]) = (json!("lexer"), json!(risk));
    setup.owner("worktrees.remove", params);
    setup.until("the worktree to go", |_| !folder.exists());
    assert!(setup.controller.thread(ThreadId::new(id.parse().unwrap())).is_some(), "the chat stays");
}

#[test]
fn a_project_without_a_repository_has_no_worktrees() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let failed = setup.af(lead, &["new", "codex", "Parser", "--worktree", "parser"]);
    assert!(failed.err.contains("not in a Git repository"), "{}", failed.err);
    assert_eq!(setup.af(lead, &["ls"]).ok(), "", "no subagent is left behind");
    assert_eq!(setup.af(lead, &["worktree"]).ok(), "");
}

#[test]
fn the_user_removes_a_worktree_and_old_build_folders_in_the_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let bench = Bench::new();
    let folder = bench.make("lexer", 99);
    commit(&folder, "work.txt");
    build_folder(&folder.join("target"), 20);

    let mut controller = Controller::production(None);
    let executable = Path::new(env!("CARGO_BIN_EXE_akerflux"));
    controller.open_aliases(&Profile::new(bench.root.path()), executable);
    let controller = Rc::new(RefCell::new(controller));
    let ui = AppWindow::new().unwrap();
    let configs = Rc::new(VecModel::default());
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let _bridge = AppBridge::attach(&ui, controller.clone(), configs);
    let model = ui.global::<ProjectSettingsModel>();
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            controller.borrow_mut().poll();
            model.invoke_refresh_worktrees();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    model.invoke_open_scope(bench.project.to_str().unwrap().into());
    model.invoke_select_tab(7);
    assert!(!model.get_worktrees_open());
    model.set_commit_rules("Draft commit rule".into());
    model.invoke_select_git_section(true);
    assert!(model.get_worktrees_open());
    let row = || model.get_items().row_data(0).unwrap();
    until("the check", &|| row().description == "1 commit not merged");
    assert_eq!((row().name.as_str(), row().origin.as_str()), ("lexer", "chat deleted"));

    assert!(model.get_main_read_only());
    model.invoke_protect_main(false);
    assert!(!model.get_main_read_only());
    model.invoke_protect_main(true);
    let contents = controller.borrow().project_contents(&bench.project);
    assert_eq!(contents.main_writable, Some(false));

    model.invoke_clean_builds(false);
    until("the search", &|| !model.get_builds_size().is_empty());
    assert!(model.get_builds_text().contains("unused for 20 days"), "{}", model.get_builds_text());
    assert!(folder.join("target").exists(), "only shown");
    model.invoke_clean_builds(true);
    until("the build folder to go", &|| !folder.join("target").exists());

    model.invoke_edit("lexer".into());
    assert_eq!(model.get_content(), "Remove lexer and lose 1 commit not merged?");
    assert!(folder.exists(), "only asked");
    model.invoke_remove("lexer".into());
    assert_eq!(model.get_error(), "");
    until("the worktree to go", &|| model.get_items().row_count() == 0);
    model.invoke_select_git_section(false);
    assert!(!model.get_worktrees_open());
    assert_eq!(model.get_commit_rules(), "Draft commit rule");
    assert!(!folder.exists());
    assert_eq!(bench.branches(), "main");
}
