//! Background jobs, started through `af` like an agent does.

use crate::agent_tooling::Setup;
use crate::heavy_commands::{hold, host_messages, jobs, release};
use akerflux::domain::ThreadId;
use std::fs;
use std::path::PathBuf;

/// Runs until the file `end` in the project exists, a minute at most, and fails.
const JOB: &str = "echo running; i=0; while [ ! -e end ] && [ $i -lt 3000 ]; do sleep 0.02; i=$((i+1)); done; echo the end; exit 3";

fn log_of(output: &str) -> PathBuf {
    output.lines().find_map(|line| line.strip_prefix("Log: ")).expect("log").into()
}

fn end(setup: &Setup) {
    fs::write(setup.project.join("end"), "").unwrap();
}

/// The process ID that a job wrote into `name`.
fn pid(setup: &mut Setup, name: &str) -> i32 {
    let file = setup.project.join(name);
    let read = || fs::read_to_string(&file).ok().filter(|text| text.ends_with('\n'));
    setup.until("the process ID", |_| read().is_some());
    read().unwrap().trim().parse().unwrap()
}

fn ended(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "))
}

#[test]
fn a_finished_job_wakes_the_chat_with_the_end_of_its_log() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let id = ThreadId::new(chat);
    let out = setup.af(chat, &["bg", JOB]).ok();
    assert!(out.starts_with("Job 1 runs in the background.\n"), "{out}");
    let log = log_of(&out);
    assert!(setup.controller.job_note(id).starts_with("In the background: "));
    let listed = setup.af(chat, &["jobs"]).ok();
    assert!(listed.contains("in the background, no turn"), "{listed}");
    // The shell of the agent may hold a lock while it starts a job.
    let locked = "exec 9> lock; flock -n 9 && af bg 'sleep 60' > other && exec 9>&- && flock -n lock true";
    assert_eq!(setup.run(chat, "sh", &["-c", locked], "").code, Some(0), "the job has the lock");
    let other = jobs(&mut setup, chat)[1]["job"].to_string();
    setup.af(chat, &["jobs", "rm", &other]).ok();
    fs::remove_file(log_of(&fs::read_to_string(project.join("other")).unwrap())).unwrap();
    // It takes no turn from a heavy command, also when that is inside it.
    let nested = setup.af(chat, &["bg", "af run echo heavy > heavy"]).ok();
    setup.until("the nested command", |setup| setup.project.join("heavy").exists());
    setup.until("the first update", |setup| !host_messages(setup, chat).is_empty());
    assert!(host_messages(&setup, chat)[0].contains("exit code 0"));

    end(&setup);
    setup.until("the update", |setup| host_messages(setup, chat).len() == 2);
    let told = host_messages(&setup, chat).remove(1);
    assert!(told.starts_with("[Akerflux] Background job finished:\n- Job 1 `"), "{told}");
    assert!(told.contains("exit code 3 after"), "{told}");
    assert!(told.contains("\n  > running\n  > the end\n"), "{told}");
    assert_eq!(fs::read_to_string(&log).unwrap(), "running\nthe end\n");
    assert_eq!(setup.controller.job_note(id), "");
    for log in [log, log_of(&nested)] {
        fs::remove_file(log).unwrap();
    }
}

#[test]
fn a_heavy_job_waits_for_its_turn_in_the_background() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (first, second) = (setup.chat(&project), setup.chat(&project));
    let holder = hold(&mut setup, first);
    let out = setup.af(second, &["run", "--bg", "no-such-program"]).ok();
    assert!(out.contains("waits in the background for its turn. Waiting for #"), "{out}");
    assert!(setup.controller.job_note(ThreadId::new(second)).ends_with(": no-such-program"));
    assert!(host_messages(&setup, second).is_empty());
    release(&setup);
    setup.finish(holder).ok();
    setup.until("the update", |setup| !host_messages(setup, second).is_empty());
    let told = host_messages(&setup, second).remove(0);
    assert!(told.contains("could not start"), "{told}");
    fs::remove_file(log_of(&out)).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn stop_ends_the_job_and_does_not_wake_the_chat() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let script = |name: &str| format!("sleep 60 & echo $! > {name}; wait");
    let mut logs = Vec::new();
    for (name, by_button) in [("one", true), ("two", false)] {
        logs.push(log_of(&setup.af(chat, &["bg", &script(name)]).ok()));
        let sleeping = pid(&mut setup, name);
        assert!(!ended(sleeping));
        if by_button {
            setup.controller.stop_jobs(ThreadId::new(chat));
        } else {
            let id = jobs(&mut setup, chat)[0]["job"].to_string();
            setup.af(chat, &["jobs", "rm", &id]).ok();
        }
        setup.until("the whole job to end", |_| ended(sleeping));
        assert!(jobs(&mut setup, chat).is_empty());
    }
    assert!(host_messages(&setup, chat).is_empty());

    // Killed from outside, for example together with the sandbox.
    logs.push(log_of(&setup.af(chat, &["bg", "echo $PPID > three; exec sleep 60"]).ok()));
    let supervisor = pid(&mut setup, "three");
    let killed = std::process::Command::new("kill").args(["-9", &supervisor.to_string()]).status();
    assert!(killed.unwrap().success());
    setup.until("the update", |setup| !host_messages(setup, chat).is_empty());
    let told = host_messages(&setup, chat).remove(0);
    assert!(told.contains("ended without a result"), "{told}");
    for log in logs {
        fs::remove_file(log).unwrap();
    }
}

#[test]
fn a_parent_hears_from_a_child_after_its_job() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);
    let child = setup.child(parent, "Child");
    let name = child.to_string();
    let log = log_of(&setup.af(child, &["bg", JOB]).ok());
    setup.af(parent, &["send", &name, "Start"]).ok();
    let turns = |setup: &Setup| {
        setup.controller.thread(ThreadId::new(child)).unwrap().completed_turns.len()
    };
    setup.until("the turn of the child", |setup| turns(setup) == 1);
    let listed = setup.af(parent, &["ls"]).ok();
    assert!(listed.contains("\tidle\t") && listed.trim_end().ends_with("\tworks in the background"), "{listed}");
    assert_eq!(setup.af(parent, &["wait", &name, "--timeout", "1"]).code, Some(124));
    assert!(host_messages(&setup, parent).is_empty(), "the child has not finished");

    end(&setup);
    setup.until("the update", |setup| !host_messages(setup, parent).is_empty());
    assert_eq!(turns(&setup), 2, "the result woke the child");
    let told = host_messages(&setup, parent);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].matches("turn completed").count(), 1, "{}", told[0]);
    fs::remove_file(log).unwrap();
}

fn told_after_restart(setup: &Setup, chat: u64) -> Vec<String> {
    let mut told = host_messages(setup, chat);
    told.retain(|text| text.starts_with("[Akerflux] Akerflux was closed and started again."));
    told
}

fn listed_work(setup: &Setup) -> String {
    fs::read_to_string(setup.profile.join("background-work.json")).unwrap_or_default()
}

#[test]
fn a_restart_wakes_the_chats_whose_jobs_it_ended() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);
    let child = setup.child(parent, "Child");
    let other = setup.chat(&project);
    let running = log_of(&setup.af(child, &["run", "--bg", JOB]).ok());
    let waiting = log_of(&setup.af(child, &["run", "--bg", "echo never > never"]).ok());
    assert_eq!(setup.af(other, &["run", "--wait", "0", "echo", "place"]).code, Some(75));
    setup.af(parent, &["send", &child.to_string(), "Start"]).ok();
    let idle = |setup: &Setup, chat: u64| {
        let chat = setup.controller.thread(ThreadId::new(chat)).unwrap();
        chat.active_turn().is_none() && !chat.completed_turns.is_empty()
    };
    setup.until("the turn of the child", |setup| idle(setup, child));
    // The list is there before the app closes, because it can also be killed.
    setup.until("the list", |setup| listed_work(setup).contains("place"));
    assert!(host_messages(&setup, parent).is_empty(), "the child has not finished");

    setup.restart();
    setup.until("the updates", |setup| {
        !told_after_restart(setup, child).is_empty()
            && !told_after_restart(setup, other).is_empty()
            && !host_messages(setup, parent).is_empty()
    });
    let told = told_after_restart(&setup, child).remove(0);
    assert!(told.contains(&format!("`: interrupted\n  Log: {}\n", running.display())), "{told}");
    assert!(told.contains(&format!("`: not started\n  Log: {}\n", waiting.display())), "{told}");
    let told = told_after_restart(&setup, other).remove(0);
    assert!(told.contains("- `af run echo place` in /"), "{told}");
    assert!(told.contains("lost its place in the queue"), "{told}");
    assert!(told_after_restart(&setup, parent).is_empty(), "it had no job");
    let told = host_messages(&setup, parent).remove(0);
    assert!(told.contains("turn completed"), "the parent hears from the child: {told}");
    assert!(!project.join("never").exists());

    setup.until("all turns", |setup| [parent, child, other].iter().all(|chat| idle(setup, *chat)));
    assert_eq!(listed_work(&setup).trim(), "{}");
    setup.restart();
    let mut polls = 0;
    setup.until("some polls", |_| {
        polls += 1;
        polls > 20
    });
    assert_eq!(told_after_restart(&setup, child).len(), 1, "it is told once");
    for log in [running, waiting] {
        fs::remove_file(log).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_restart_wakes_a_chat_whose_agent_ran_a_command_itself() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);
    let (busy, done) = (setup.child(parent, "Busy"), setup.child(parent, "Done"));
    let file = project.join("end");
    let wait = format!("i=0; while [ ! -e {} ] && [ $i -lt 3000 ]; do sleep 0.02; i=$((i+1)); done", file.display());
    setup.af(parent, &["send", &busy.to_string(), &format!("In the background: {wait}")]).ok();
    setup.af(parent, &["send", &done.to_string(), "In the background: true"]).ok();
    setup.until("the list", |setup| listed_work(setup).contains("Commands that you ran"));
    // The first look can still see the command that ends at once.
    setup.until("the end of the other command", |setup| {
        let list = listed_work(setup);
        list.contains(&format!("\"{busy}\"")) && !list.contains(&format!("\"{done}\""))
    });

    setup.restart();
    setup.until("the update", |setup| !told_after_restart(setup, busy).is_empty());
    let told = told_after_restart(&setup, busy).remove(0);
    assert!(told.contains("\n- Commands that you ran in the background: "), "{told}");
    assert!(told_after_restart(&setup, done).is_empty());
    end(&setup);
}
