//! `af run`, `af bg` and `af jobs`: heavy commands that take turns, and
//! background jobs. The host hands out the turns, and the command runs here, as
//! a child of the caller's shell.

use super::short::{rejected, rows, show, text};
use super::*;
use std::process::{Command, ExitStatus};

#[cfg(unix)]
mod background;
#[cfg(not(unix))]
mod background {
    use super::*;

    pub(super) fn start(_: &Globals, _: &Heavy, _: bool) -> Result<i32, CliError> {
        Err(rejected("Background jobs are not available on this system.".into()))
    }
}

const HELP: &str = "\
af run [OPTIONS] COMMAND [ARGUMENT...]    A heavy command, when it is its turn
af bg COMMAND [ARGUMENT...]               Any other command, in the background

Builds, test suites and other heavy commands of all agents take turns. The
output and the exit code are those of COMMAND.
One quoted argument with spaces runs in `sh`: af run \"make && make test\"

  --bg                      Wait and run in the background, see below
  --unless-running PROGRAM  Also wait until no such program runs (repeatable)
  --wait SECONDS            How long to wait here, 20 by default in a chat

Exit code 75 means that COMMAND has not started yet. Your place is kept: an
update tells you when it is your turn, then run the same command again.
Options come before COMMAND. Leave out options like `-j`: the limit of threads
is in the environment, for other tools as AKERFLUX_THREADS.

`af bg` and `af run --bg` return at once and name a log file. You can end your
turn: when COMMAND ends, an update brings the exit code and the end of the log.
Stop ends background jobs, and so does closing Akerflux.

  af jobs                             Who runs, who waits for whom, the limits
  af jobs limit [N] [--threads N|all] Commands at once and threads of each
  af jobs rm ID                       Give up a place, or stop a background job
";

/// Marks the commands that a job starts, so they use its turn.
const JOB: &str = "AKERFLUX_JOB";
/// `EX_TEMPFAIL`: the command has not run, try again later.
const NOT_STARTED: i32 = 75;
/// Shorter than the time limit that agents have for one tool call.
const PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(200);
/// How long a command may take to end after its caller is gone.
const GRACE: Duration = Duration::from_secs(2);
/// A wait shorter than this is not worth a line.
const QUIET: Duration = Duration::from_millis(700);

struct Heavy {
    /// The command as one line, for the queue.
    line: String,
    program: String,
    arguments: Vec<String>,
    unless_running: Vec<String>,
    wait: Option<Duration>,
    background: bool,
}

fn parse(args: &[String]) -> Result<Option<Heavy>, CliError> {
    let mut args = args.iter();
    let (mut wait, mut unless_running, mut background) = (None, Vec::new(), false);
    let first = loop {
        let Some(arg) = args.next() else {
            return Err(CliError::Usage("missing command. See `af run --help`.".into()));
        };
        let mut value = || {
            args.next().ok_or_else(|| CliError::Usage(format!("{arg} requires a value")))
        };
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--bg" => background = true,
            "--wait" => wait = Some(Duration::from_secs(parse_u64(value()?, "--wait")?)),
            "--unless-running" => unless_running.push(value()?.clone()),
            "--" => match args.next() {
                Some(first) => break first,
                None => return Err(CliError::Usage("missing command after --".into())),
            },
            option if option.starts_with('-') => {
                return Err(CliError::Usage(format!(
                    "unknown option {option}. Options of the command go after it. See `af run --help`."
                )));
            }
            _ => break arg,
        }
    };
    let rest = args.cloned().collect::<Vec<_>>();
    let script = rest.is_empty() && first.contains(char::is_whitespace);
    Ok(Some(if script {
        Heavy {
            line: shell_words::quote(first).into_owned(),
            program: "sh".into(),
            arguments: vec!["-c".into(), first.clone()],
            unless_running,
            wait,
            background,
        }
    } else {
        Heavy {
            line: shell_words::join(std::iter::once(first).chain(&rest)),
            program: first.clone(),
            arguments: rest,
            unless_running,
            wait,
            background,
        }
    }))
}

pub(super) fn run(globals: &Globals, name: &str, args: &[String]) -> Result<i32, CliError> {
    let Some(heavy) = parse(args)? else {
        print!("{HELP}");
        return Ok(0);
    };
    if heavy.background || name == "bg" {
        if heavy.wait.is_some() {
            return Err(CliError::Usage("--wait is for a command in the foreground".into()));
        }
        return background::start(globals, &heavy, name == "run");
    }
    let caller = parent_process();
    let inside = std::env::var(JOB).ok();
    let mut client = open_client(globals)?;
    let started = Instant::now();
    let mut turn = client
        .call(
            "jobs.run",
            json!({
                "command": heavy.line,
                "folder": current_directory_path(),
                "unless_running": heavy.unless_running,
                "inside": inside
            }),
        )
        .map_err(CliError::from_rpc)?;
    let ask = json!({ "job": turn["job"] });
    // A script cannot come back later, and a terminal is not told about it.
    let keeps_place = turn["keeps_place"] == true;
    let patience = heavy.wait.or((keeps_place && inside.is_none()).then_some(PATIENCE));
    let mut told = false;
    while turn["state"] != "running" {
        if parent_process() != caller {
            return Ok(NOT_STARTED);
        }
        let waited = started.elapsed();
        let over = patience.is_some_and(|patience| waited >= patience);
        if !told && (over || waited >= QUIET)
            && let Some(waiting) = turn["waiting"].as_str()
        {
            eprintln!("{waiting}");
            told = true;
        }
        if over {
            if globals.json {
                println!("{turn}");
            }
            if keeps_place {
                eprintln!(
                    "Not started yet. Your place in the queue is kept (job {}).\nYou can end your turn: an update tells you when it is your turn. Then run the same command again.",
                    turn["job"]
                );
            } else {
                eprintln!("Not started: the wait is over.");
            }
            return Ok(NOT_STARTED);
        }
        std::thread::sleep(patience.map_or(POLL, |patience| POLL.min(patience - waited)));
        turn = client.call("jobs.run", ask.clone()).map_err(CliError::from_rpc)?;
    }
    let status = supervise(&mut command(&heavy, &turn), caller);
    // The turn ends with this connection.
    drop(client);
    match status {
        Ok(status) => Ok(exit_code(status)),
        Err(error) => {
            eprintln!("{}: {error}", heavy.program);
            Ok(if error.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 })
        }
    }
}

fn command(heavy: &Heavy, turn: &Value) -> Command {
    let mut command = Command::new(&heavy.program);
    command
        .args(&heavy.arguments)
        .env(JOB, text(turn, "token"))
        .envs(thread_limits(turn["threads"].as_u64(), std::env::var("MAKEFLAGS").ok()));
    command
}

/// The variables that common build tools and test runners read. `nproc` follows
/// `OMP_NUM_THREADS`, so `-j$(nproc)` is limited too.
fn thread_limits(threads: Option<u64>, make: Option<String>) -> Vec<(&'static str, String)> {
    let Some(threads) = threads else {
        return Vec::new();
    };
    let mut limits = [
        "AKERFLUX_THREADS",
        "CARGO_BUILD_JOBS",
        "RUST_TEST_THREADS",
        "CMAKE_BUILD_PARALLEL_LEVEL",
        "GOMAXPROCS",
        "OMP_NUM_THREADS",
        "RAYON_NUM_THREADS",
    ]
    .map(|name| (name, threads.to_string()))
    .to_vec();
    // An outer `make` already shares its jobs out.
    let make = make.unwrap_or_default();
    if !make.contains("jobserver") {
        limits.push(("MAKEFLAGS", format!("{make} -j{threads}").trim().to_owned()));
    }
    limits
}

/// The process that called `af`. Another number later means that it has ended.
fn parent_process() -> u32 {
    #[cfg(unix)]
    return std::os::unix::process::parent_id();
    #[cfg(not(unix))]
    0
}

/// Runs the command to its end. It does not outlive this process, because the
/// turn does not either, and this process does not outlive its caller: nobody
/// could stop the command then, and it would keep the turn.
fn supervise(command: &mut Command, caller: u32) -> std::io::Result<ExitStatus> {
    end_with_parent(command);
    let mut child = command.spawn()?;
    // The terminal sends Ctrl+C to the command too, which may clean up first.
    #[cfg(unix)]
    // SAFETY: ignoring a signal installs no handler.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
    }
    #[cfg(unix)]
    if let Ok(id) = i32::try_from(child.id()) {
        std::thread::spawn(move || {
            while parent_process() == caller {
                std::thread::sleep(POLL);
            }
            // SAFETY: kill(2) touches no memory. This process exits as soon as
            // the command has ended, so the number still belongs to it.
            unsafe {
                libc::kill(id, libc::SIGTERM);
                std::thread::sleep(GRACE);
                libc::kill(id, libc::SIGKILL);
            }
        });
    }
    child.wait()
}

#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn end_with_parent(command: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id();
        // SAFETY: both calls are async-signal-safe and touch no memory.
        unsafe {
            command.pre_exec(move || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::other("af has ended"));
                }
                Ok(())
            });
        }
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

pub(super) fn jobs(globals: &Globals, mut args: Vec<String>) -> Result<i32, CliError> {
    if args.is_empty() {
        let value = call(globals, "jobs.list", json!({}))?;
        show(globals, &value, |value| {
            println!("{}", limits_line(&value["limits"]));
            rows(value, "jobs").for_each(|job| println!("{}", job_line(job)));
        });
        return Ok(0);
    }
    match args.remove(0).as_str() {
        "limit" => {
            let mut params = json!({});
            if let Some(threads) = take_value(&mut args, "--threads")? {
                let all = threads == "all";
                params["threads"] = json!(if all { 0 } else { parse_u64(&threads, "--threads")? });
            }
            if !args.is_empty() {
                params["running"] = json!(parse_u64(&args.remove(0), "number of commands")?);
            }
            ensure_positional(&args, 0, "Use `af jobs limit [N] [--threads N|all]`.")?;
            let value = call(globals, "jobs.limit", params)?;
            show(globals, &value, |value| println!("{}", limits_line(&value["limits"])));
            Ok(0)
        }
        "rm" => {
            let id = parse_u64(&take_positional(&mut args, "job ID")?, "job ID")?;
            ensure_positional(&args, 0, "Use `af jobs rm ID`.")?;
            let value = call(globals, "jobs.remove", json!({ "job": id }))?;
            show(globals, &value, |_| println!("{id}\tremoved"));
            Ok(0)
        }
        other => Err(rejected(format!("Unknown action {other}. Use `af jobs`, `af jobs limit` or `af jobs rm ID`."))),
    }
}

fn limits_line(limits: &Value) -> String {
    let threads = match limits["threads"].as_u64() {
        Some(1) => "1 thread each".into(),
        Some(threads) => format!("{threads} threads each"),
        None => "all threads".into(),
    };
    let set_by = match limits["set_by"].as_u64() {
        Some(chat) => format!(", set by #{chat}"),
        None => String::new(),
    };
    format!("{} at once, {threads}{set_by}", limits["running"])
}

fn job_line(job: &Value) -> String {
    let mut line = [
        job["job"].to_string(),
        text(job, "state"),
        text(job, "owner"),
        job["command"].as_str().unwrap_or_default().to_owned(),
    ]
    .join("\t");
    let waits = rows(job, "waits_for")
        .map(Value::to_string)
        .chain(rows(job, "programs").filter_map(Value::as_str).map(str::to_owned))
        .collect::<Vec<_>>();
    if !waits.is_empty() {
        line.push_str(&format!("\tfor {}", waits.join(", ")));
    }
    if job["background"] == true {
        line.push_str("\tin the background");
        if job["needs_turn"] == false {
            line.push_str(", no turn");
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Heavy {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let Ok(Some(heavy)) = parse(&args) else {
            panic!("{args:?} is a command");
        };
        heavy
    }

    #[test]
    fn options_of_the_command_are_left_alone() {
        let heavy = parsed(&["--wait", "5", "cargo", "test", "--wait", "--json", "a b"]);
        assert_eq!(heavy.wait, Some(Duration::from_secs(5)));
        assert_eq!(heavy.program, "cargo");
        assert_eq!(heavy.arguments, ["test", "--wait", "--json", "a b"]);
        assert_eq!(heavy.line, "cargo test --wait --json 'a b'");
        let heavy = parsed(&["--unless-running", "a", "--unless-running", "b", "--", "-odd"]);
        assert_eq!((heavy.unless_running.len(), heavy.program.as_str()), (2, "-odd"));
        assert!(parse(&["--wiat".into(), "cargo".into()]).is_err());
        assert!(parse(&["--wait".into(), "5".into()]).is_err());
    }

    #[test]
    fn one_quoted_argument_is_a_shell_line() {
        let heavy = parsed(&["make && make test"]);
        assert_eq!((heavy.program.as_str(), heavy.line.as_str()), ("sh", "'make && make test'"));
        assert_eq!(heavy.arguments, ["-c", "make && make test"]);
        assert_eq!(parsed(&["make"]).program, "make");
    }

    #[test]
    fn a_running_make_keeps_its_own_job_server() {
        let make = |flags: Option<&str>| {
            let limits = thread_limits(Some(4), flags.map(str::to_owned));
            limits.iter().find(|(name, _)| *name == "MAKEFLAGS").map(|(_, value)| value.clone())
        };
        assert_eq!(make(None).as_deref(), Some("-j4"));
        assert_eq!(make(Some("-k")).as_deref(), Some("-k -j4"));
        assert_eq!(make(Some("-j --jobserver-auth=3,4")), None);
        assert!(thread_limits(None, None).is_empty());
    }
}
