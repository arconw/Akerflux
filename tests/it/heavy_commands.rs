//! The queue for heavy commands, used through `af` like an agent does.

use crate::agent_tooling::{Setup, Started};
use akerflux::domain::ThreadId;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Holds a turn until the file `go` in the project exists, for a minute at
/// most: a command must not outlive a test that was killed.
const HOLD: &str = "echo started; i=0; while [ ! -e go ] && [ $i -lt 3000 ]; do sleep 0.02; i=$((i+1)); done; echo released";

pub(crate) fn jobs(setup: &mut Setup, chat: u64) -> Vec<Value> {
    let listed = setup.af(chat, &["--json", "jobs"]).ok();
    serde_json::from_str::<Value>(&listed).unwrap()["jobs"].as_array().unwrap().clone()
}

/// Starts a command that keeps its turn, and waits until it runs.
pub(crate) fn hold(setup: &mut Setup, chat: u64) -> Started {
    let child = setup.start(chat, "af", &["run", HOLD], "");
    for _ in 0..500 {
        if jobs(setup, chat).iter().any(|job| job["state"] == "running") {
            return child;
        }
    }
    panic!("the command did not start");
}

pub(crate) fn release(setup: &Setup) {
    fs::write(setup.project.join("go"), "").unwrap();
}

/// Copies in another process. A file that this one has open for writing can get
/// into a child of another test, and then it cannot be executed.
fn copy_program(from: &str, to: &Path) {
    assert!(Command::new("cp").arg(from).arg(to).status().unwrap().success());
}

pub(crate) fn host_messages(setup: &Setup, chat: u64) -> Vec<String> {
    let chat = setup.controller.thread(ThreadId::new(chat)).unwrap();
    chat.messages.iter().filter(|message| message.host).map(|message| message.text.clone()).collect()
}

#[test]
fn a_heavy_command_keeps_its_streams_exit_code_and_limits() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let ran = setup.run(chat, "af", &["run", "sh", "-c", "cat; echo problem >&2; exit 7"], "input");
    assert_eq!((ran.code, ran.out.as_str(), ran.err.as_str()), (Some(7), "input", "problem\n"));
    let killed = setup.af(chat, &["run", "kill -9 $$"]);
    assert_eq!(killed.code, Some(137));
    assert_eq!(setup.af(chat, &["run", "no-such-program"]).code, Some(127));
    // Options after the command are its own, also those that `af` knows.
    let echoed = setup.af(chat, &["run", "echo", "--json", "--help", "--profile", "x"]).ok();
    assert_eq!(echoed, "--json --help --profile x\n");

    let free = setup.af(chat, &["run", "echo ${CARGO_BUILD_JOBS-none}"]).ok();
    assert_eq!(free, "none\n");
    let limits = setup.af(chat, &["jobs", "limit", "2", "--threads", "3"]).ok();
    assert_eq!(limits, format!("2 at once, 3 threads each, set by #{chat}\n"));
    let limited = setup.af(chat, &["run", "echo $CARGO_BUILD_JOBS $RUST_TEST_THREADS $MAKEFLAGS"]);
    assert_eq!(limited.ok(), "3 3 -j3\n");
    let child = setup.child(chat, "Child");
    let refused = setup.af(child, &["jobs", "limit", "9"]);
    assert_eq!(refused.code, Some(5), "{}", refused.err);
    assert!(setup.af(chat, &["jobs", "limit", "0"]).code != Some(0));
    assert!(setup.af(child, &["jobs"]).ok().starts_with("2 at once, 3 threads each"));
}

#[test]
fn a_heavy_command_inside_another_one_does_not_wait_for_it() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    // The marker of the outer command can get lost on the way.
    for inner in ["af run", "env -u AKERFLUX_JOB af run", "af run sh -c 'af run \"$@\"' sh"] {
        let out = setup.af(chat, &["run", &format!("{inner} echo inner && echo outer")]).ok();
        assert_eq!(out, "inner\nouter\n", "{inner}");
    }
    // It also may not wait for the end of a program that started it.
    let name = format!("afs{}", std::process::id());
    let shell = setup.root.path().join(&name);
    copy_program("/bin/sh", &shell);
    let script = format!("af run --unless-running {name} echo inner; true");
    let args = ["run", "--unless-running", "no-such-program", shell.to_str().unwrap(), "-c", &script];
    assert_eq!(setup.af(chat, &args).ok(), "inner\n");
    assert!(jobs(&mut setup, chat).is_empty());
}

#[test]
fn a_long_wait_keeps_the_place_and_the_chat_is_told_about_its_turn() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (first, second) = (setup.chat(&project), setup.chat(&project));
    let elsewhere = setup.root.path().canonicalize().unwrap().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let foreign = setup.chat(&elsewhere);
    let holder = hold(&mut setup, first);

    let args = ["run", "--wait", "0", "echo", "done"];
    let waited = setup.af(second, &args);
    assert_eq!((waited.code, waited.out.as_str()), (Some(75), ""), "{}", waited.err);
    assert!(waited.err.starts_with(&format!("Waiting for #{first} “")), "{}", waited.err);
    assert!(waited.err.contains("echo started") && waited.err.contains("place"), "{}", waited.err);
    let badge = setup.controller.job_note(ThreadId::new(second));
    assert!(badge.starts_with(&format!("Waiting for #{first} “")), "{badge}");
    assert!(badge.ends_with(": echo done"), "{badge}");
    assert_eq!(setup.controller.job_note(ThreadId::new(first)), "");

    // Asking again does not add a second place.
    assert_eq!(setup.af(second, &args).code, Some(75));
    let listed = jobs(&mut setup, first);
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[1]["waits_for"][0], listed[0]["job"]);
    let id = listed[1]["job"].to_string();
    let hidden = setup.af(foreign, &["jobs"]).ok();
    assert_eq!(hidden.matches("another project").count(), 2, "{hidden}");
    assert!(!hidden.contains("echo"), "{hidden}");
    assert_ne!(setup.af(foreign, &["jobs", "rm", &id]).code, Some(0));
    assert_eq!(setup.af(first, &["jobs", "rm", &id]).code, Some(5), "it belongs to another chat");

    assert!(host_messages(&setup, second).is_empty());
    release(&setup);
    assert_eq!(setup.finish(holder).ok(), "started\nreleased\n");
    setup.until("the update", |setup| !host_messages(setup, second).is_empty());
    let told = host_messages(&setup, second).remove(0);
    assert!(told.starts_with("[Akerflux] It is your turn"), "{told}");
    assert!(told.contains("`af run echo done`"), "{told}");
    // The turn is held for it, so nobody else starts now.
    assert_eq!(setup.af(foreign, &["run", "--wait", "0", "true"]).code, Some(75));
    assert_eq!(setup.af(second, &["run", "echo", "done"]).ok(), "done\n");
    assert_eq!(host_messages(&setup, second).len(), 1);
}

#[test]
fn a_stopped_chat_loses_the_place_it_kept() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (first, second) = (setup.chat(&project), setup.chat(&project));
    let holder = hold(&mut setup, first);
    assert_eq!(setup.af(second, &["run", "--wait", "0", "true"]).code, Some(75));
    setup.controller.stop(ThreadId::new(second));
    assert_eq!(jobs(&mut setup, first).len(), 1);
    assert_eq!(setup.controller.job_note(ThreadId::new(second)), "");
    release(&setup);
    setup.finish(holder).ok();
    assert!(host_messages(&setup, second).is_empty());
}

#[test]
fn a_command_waits_until_a_program_stops() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let name = format!("afb{}", std::process::id());
    let program = setup.root.path().join(&name);
    copy_program("/bin/sleep", &program);
    let mut running = Started(Some(Command::new(&program).arg("60").spawn().unwrap()));

    let waiting = setup.start(chat, "af", &["run", "--unless-running", &name, "echo", "ran"], "");
    let id = ThreadId::new(chat);
    setup.until("the program to be found", |setup| !setup.controller.job_note(id).is_empty());
    let expected = format!("Waiting for {name} ({}) to stop: echo ran", running.get().id());
    assert_eq!(setup.controller.job_note(id), expected);
    // Nobody waits for a command that cannot start yet.
    assert_eq!(setup.af(chat, &["run", "echo", "passed"]).ok(), "passed\n");
    drop(running);
    assert_eq!(setup.finish(waiting).ok(), "ran\n");
}

#[cfg(target_os = "linux")]
#[test]
fn a_turn_ends_with_its_wrapper_or_with_the_caller_of_that() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let read = |file: &Path| fs::read_to_string(file).ok().filter(|text| text.ends_with('\n'));
    let run = "af run 'echo $$ > pid; exec sleep 60'";
    // The second shell stays above `af`, like the shell of an agent.
    for script in [format!("exec {run}"), format!("{run}; true")] {
        let killed = setup.start(chat, "sh", &["-c", &script], "");
        let file = project.join("pid");
        setup.until("the command to start", |_| read(&file).is_some());
        let command = Path::new("/proc").join(read(&file).unwrap().trim());
        fs::remove_file(&file).unwrap();
        assert!(command.exists());
        drop(killed);
        setup.until("the command to end", |_| {
            fs::read_to_string(command.join("stat")).map_or(true, |stat| stat.contains(") Z "))
        });
        assert_eq!(setup.af(chat, &["run", "echo", "next"]).ok(), "next\n", "{script}");
        assert!(jobs(&mut setup, chat).is_empty());
    }
}
