//! A background job: a detached copy of `af` waits for the turn, runs the
//! command and tells the host how it ended.

use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Child;

const GRACE: Duration = Duration::from_secs(2);
const MAX_TAIL: u64 = 16 * 1024;

pub(super) fn start(globals: &Globals, heavy: &Heavy, queued: bool) -> Result<i32, CliError> {
    let failed = |error: std::io::Error| rejected(format!("The job did not start: {error}"));
    let (log, path) = tempfile::Builder::new()
        .prefix("af-job-")
        .suffix(".log")
        .tempfile()
        .and_then(|file| file.keep().map_err(|error| error.error))
        .map_err(failed)?;
    let (mut reader, writer) = UnixStream::pair().map_err(failed)?;
    let _ = std::io::stdout().flush();
    // SAFETY: the CLI has one thread, so the copy may go on as usual.
    match unsafe { libc::fork() } {
        -1 => Err(failed(std::io::Error::last_os_error())),
        0 => {
            drop(reader);
            detach(&log, &writer);
            work(globals, heavy, queued, &path, writer);
            std::process::exit(0);
        }
        _ => {
            drop(writer);
            let mut answer = String::new();
            let _ = reader.read_to_string(&mut answer);
            let answer = serde_json::from_str::<Value>(&answer).unwrap_or_default();
            if let Some(code) = answer["code"].as_i64() {
                let _ = std::fs::remove_file(&path);
                if globals.json {
                    println!("{}", json!({ "error": answer["error"] }));
                }
                eprintln!("{}", text(&answer["error"], "message"));
                return Ok(code as i32);
            }
            if answer["job"].is_null() {
                return Err(rejected("The job ended before it could start.".into()));
            }
            show(globals, &answer, |job| {
                let id = &job["job"];
                if job["state"] == "running" {
                    println!("Job {id} runs in the background.");
                } else {
                    let waiting = job["waiting"].as_str().unwrap_or_default();
                    println!("{}", format!("Job {id} waits in the background for its turn. {waiting}").trim());
                }
                println!(
                    "Log: {}\nYou can end your turn: an update brings the exit code and the end of the log.",
                    text(job, "log")
                );
            });
            Ok(0)
        }
    }
}

/// Leaves the shell of the agent, which would wait for the output or end the
/// job together with the call.
fn detach(log: &std::fs::File, keep: &UnixStream) {
    let null = std::fs::File::open("/dev/null");
    // SAFETY: all descriptors are open, and the calls touch no memory.
    unsafe {
        libc::setsid();
        if let Ok(null) = &null {
            libc::dup2(null.as_raw_fd(), 0);
        }
        libc::dup2(log.as_raw_fd(), 1);
        libc::dup2(log.as_raw_fd(), 2);
    }
    drop(null);
    // Anything else came from the caller: a pipe that it waits for, or a file
    // that it has locked.
    let open = std::fs::read_dir("/dev/fd").into_iter().flatten().flatten();
    let open = open
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|id| *id > 2 && *id != keep.as_raw_fd() && *id != log.as_raw_fd())
        .collect::<Vec<_>>();
    for id in open {
        // SAFETY: nothing in this process uses these descriptors.
        unsafe { libc::close(id) };
    }
}

fn work(globals: &Globals, heavy: &Heavy, queued: bool, log: &Path, mut writer: UnixStream) {
    let params = json!({
        "command": heavy.line,
        "folder": current_directory_path(),
        "unless_running": heavy.unless_running,
        "inside": std::env::var(JOB).ok(),
        "background": true,
        "queued": queued,
        "log": log
    });
    let joined = open_client(globals)
        .and_then(|mut client| {
            let turn = client.call("jobs.run", params).map_err(CliError::from_rpc)?;
            Ok((client, turn))
        });
    let (mut client, mut turn) = match joined {
        Ok(joined) => joined,
        Err(error) => {
            let detail = json!({ "code": error.machine(), "message": error.message() });
            let _ = write!(writer, "{}", json!({ "code": error.code(), "error": detail }));
            return;
        }
    };
    let ask = json!({ "job": turn["job"] });
    let mut answer = turn.clone();
    answer["log"] = json!(log);
    if let Some(answer) = answer.as_object_mut() {
        answer.remove("token");
    }
    let _ = write!(writer, "{answer}");
    drop(writer);

    // An error means that the job was stopped or that the host has ended.
    while turn["state"] != "running" {
        std::thread::sleep(POLL);
        let Ok(next) = client.call("jobs.run", ask.clone()) else {
            return;
        };
        turn = next;
    }
    let mut command = command(heavy, &turn);
    end_with_parent(&mut command);
    let result = match command.process_group(0).spawn() {
        Err(error) => format!("could not start: {error}"),
        Ok(mut child) => loop {
            match child.try_wait() {
                Ok(Some(status)) => break describe(status),
                Ok(None) => {}
                Err(error) => break format!("could not be watched: {error}"),
            }
            if client.call("jobs.run", ask.clone()).is_err() {
                stop(&mut child);
                return;
            }
            std::thread::sleep(POLL);
        },
    };
    let mut finished = ask;
    finished["result"] = json!(result);
    finished["tail"] = json!(tail(log).unwrap_or_default());
    let _ = client.call("jobs.run", finished);
}

fn describe(status: ExitStatus) -> String {
    match std::os::unix::process::ExitStatusExt::signal(&status) {
        Some(signal) => format!("ended by signal {signal}"),
        None => format!("exit code {}", exit_code(status)),
    }
}

/// Ends the command with everything in its process group.
fn stop(child: &mut Child) {
    let group = -(child.id() as i32);
    let signal = |signal| {
        // SAFETY: kill(2) touches no memory. The number stays taken while the
        // group has a member.
        unsafe { libc::kill(group, signal) }
    };
    signal(libc::SIGTERM);
    let deadline = Instant::now() + GRACE;
    // The group can have members after its first process has ended.
    while signal(0) == 0 {
        let _ = child.try_wait();
        if Instant::now() >= deadline {
            signal(libc::SIGKILL);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.wait();
}

fn tail(log: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(log)?;
    let start = file.metadata()?.len().saturating_sub(MAX_TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(MAX_TAIL).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
