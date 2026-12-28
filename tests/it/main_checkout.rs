//! The read-only main checkout for agents in worktrees. The repositories are
//! new and in temporary folders.

use crate::agent_tooling::Setup;
use crate::support::scratch;
use crate::worktrees::{git, repository};
use akerflux::acp::Launch;
use akerflux::main_checkout::protect;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Runs a script as an agent in `worktree` would. `None` where the system does
/// not have bubblewrap, for example on some build servers.
fn run(project: &Path, worktree: &Path, script: &str) -> Option<String> {
    let launch = Launch::new("sh").args(["-c", script]);
    let launch = match protect(launch, project, worktree) {
        Ok(launch) => launch,
        Err(error) => {
            assert!(error.contains("project settings"), "it says what to do: {error}");
            eprintln!("skipped: {error}");
            return None;
        }
    };
    let output =
        Command::new(launch.command).args(launch.args).current_dir(worktree).output().unwrap();
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn an_agent_in_a_worktree_can_commit_but_not_change_the_main_checkout() {
    let root = scratch();
    let (main, tree) = (root.path().join("main"), root.path().join("tree"));
    repository(&main);
    git(&main, &["worktree", "add", "-q", "-b", "work", tree.to_str().unwrap()]);
    let place = main.display();
    let script = format!(
        "echo x > '{place}/file.txt' || echo kept; echo x > '{place}/new.txt' || echo no new; \
         rm -f '{place}/file.txt' || echo not deleted; mv '{place}' '{place}2' || echo not moved; \
         unshare -Urm mount -o remount,bind,rw '{place}' || echo not undone; \
         echo done > work.txt; git add work.txt; \
         git -c user.name=T -c user.email=t@example.com -c commit.gpgsign=false commit -q -m Work && echo committed"
    );
    let Some(out) = run(&main, &tree, &script) else { return };
    let lines = out.lines().collect::<Vec<_>>();
    assert_eq!(
        lines,
        ["kept", "no new", "not deleted", "not moved", "not undone", "committed"],
        "{out}"
    );
    assert_eq!(fs::read_to_string(main.join("file.txt")).unwrap(), "one\n");
    assert_eq!(git(&main, &["log", "-1", "--format=%s", "work"]), "Work");
    fs::write(main.join("file.txt"), "the user still writes").unwrap();
}

#[test]
fn a_project_that_is_a_worktree_itself_protects_both_checkouts() {
    let root = scratch();
    let (main, project) = (root.path().join("main"), root.path().join("project"));
    let tree = root.path().join("tree");
    repository(&main);
    git(&main, &["worktree", "add", "-q", "-b", "project", project.to_str().unwrap()]);
    git(&main, &["worktree", "add", "-q", "-b", "work", tree.to_str().unwrap()]);
    let script = format!(
        "for folder in '{}' '{}' .; do echo x > $folder/new.txt && echo $folder; done",
        main.display(),
        project.display()
    );
    let Some(out) = run(&project, &tree, &script) else { return };
    assert_eq!(out, ".\n");
}

#[test]
fn the_read_only_checkout_preserves_system_ssh_configuration() {
    let args = ["-G", "-T", "-F", "/etc/ssh/ssh_config", "localhost"];
    let Ok(outside) = Command::new("ssh").args(args).output() else { return };
    if !outside.status.success() {
        eprintln!("skipped: the system SSH configuration does not load");
        return;
    }
    let root = scratch();
    let (main, tree) = (root.path().join("main"), root.path().join("tree"));
    repository(&main);
    git(&main, &["worktree", "add", "-q", "-b", "work", tree.to_str().unwrap()]);
    let script = "ssh -G -T -F /etc/ssh/ssh_config localhost 2>&1";
    let Some(inside) = run(&main, &tree, script) else { return };
    assert_eq!(inside.as_bytes(), outside.stdout, "{inside}");
}

#[test]
fn the_user_is_asked_once_and_only_agents_in_worktrees_are_affected() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    repository(&project);
    let lead = setup.chat(&project);
    let asked = setup.af(lead, &["new", "codex", "Parser", "--worktree", "parser"]);
    assert_ne!(asked.code, Some(0));
    assert!(asked.err.contains("Ask the user once"), "{}", asked.err);
    assert_eq!(setup.af(lead, &["ls"]).ok(), "", "no subagent is left behind");

    let saved = setup.af(lead, &["worktree", "protect", "on"]).ok();
    assert_eq!(saved, "The main checkout is read-only for agents in worktrees.\n");
    let guide = setup.af(lead, &["skill", "show", "subagents"]).ok();
    assert!(guide.contains("The main checkout is read-only"), "{guide}");
    let undone = setup.af(lead, &["worktree", "protect", "off"]);
    assert_eq!(undone.code, Some(4), "only the user: {}", undone.err);
    assert!(!project.join(".akerflux").exists(), "the answer is in the profile");

    let plain = setup.child(lead, "Plain");
    let top = fs::canonicalize(&project).unwrap();
    assert!(!setup.sees_read_only(lead, &top) && !setup.sees_read_only(plain, &top));

    let made = setup.af(lead, &["new", "codex", "Parser", "--worktree", "parser", "Fix it"]);
    if made.code != Some(0) {
        assert!(made.err.contains("bubblewrap"), "{}", made.err);
        return;
    }
    let child = made.out.split('\t').next().unwrap().parse().unwrap();
    assert!(setup.sees_read_only(child, &top));
    setup.af(lead, &["wait", &child.to_string()]).ok();
    let prompt = setup.prompts(child).remove(0);
    assert!(prompt.contains("is read-only for you"), "{prompt}");

    setup.owner("worktrees.protect", json!({ "workspace": project, "on": false }));
    let made = setup.af(lead, &["new", "codex", "Lexer", "--worktree", "lexer"]).ok();
    let child = made.split('\t').next().unwrap().parse().unwrap();
    assert!(!setup.sees_read_only(child, &top), "{made}");
}
