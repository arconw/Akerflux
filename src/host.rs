//! The server process: the state-owning loop, its start in the background and
//! the SSH relay that joins it as the owner.

use crate::api::{ApiServer, HostStartError, Profile};
use crate::app::Controller;
use crate::build_info::BuildInfo;
use crate::keep_awake::KeepAwake;
use serde_json::json;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// SIGTERM (`systemctl stop`, shutdown) or SIGINT arrived: stop as `host stop` does.
static STOP_SIGNAL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP_SIGNAL.store(true, Ordering::SeqCst);
}

/// Without this a signal ends the server before it saves and stops its agents.
fn catch_stop_signals() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which is
        // async-signal-safe, and the action is fully initialized.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_stop_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            libc::sigemptyset(&raw mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &raw const action, std::ptr::null_mut());
        }
    }
}

/// One server: the API host, the controller it owns, autosave and the
/// keep-awake inhibitor. The headless loop and the tray both drive `tick`.
pub struct HostRuntime {
    pub server: ApiServer,
    pub controller: Controller,
    last_save: Instant,
    keep_awake: KeepAwake,
    profile: PathBuf,
    /// When left-over autostart entries were last removed.
    tidied: Option<Instant>,
}

impl HostRuntime {
    pub fn start(profile: &Profile) -> Result<Self, HostStartError> {
        let server = ApiServer::start(profile)?;
        catch_stop_signals();
        // This server owns the profile now; an earlier exit is over.
        let _ = std::fs::remove_file(profile.exit_marker_path());
        let mut controller = Controller::production(Some(profile.store()));
        server.apply_launch_environment(&mut controller);
        controller.set_mcp_servers(crate::mcp::acp_servers(profile));
        controller.enable_adapter_updates(crate::managed::releases::http_fetch());
        controller.enable_model_refresh();
        controller.refresh_selected_diff();
        // Script runs belong to the server, so they go on without a window.
        controller.enable_desktop_scripts();
        controller.hand_over_skill_parts();
        if let Some(error) = controller.startup_error() {
            eprintln!("[store] {error}");
        }
        Ok(Self {
            server,
            controller,
            last_save: Instant::now(),
            keep_awake: KeepAwake::default(),
            profile: profile.dir().to_owned(),
            tidied: None,
        })
    }

    /// Serves one round. Returns false once a stop was requested.
    pub fn tick(&mut self) -> bool {
        if STOP_SIGNAL.swap(false, Ordering::SeqCst) {
            eprintln!("[host] stopping on a signal");
            self.server.request_shutdown();
        }
        if self.tidied.is_none_or(|at| at.elapsed() >= Duration::from_secs(60 * 60)) {
            crate::server_startup::remove_leftovers(&self.profile);
            self.tidied = Some(Instant::now());
        }
        let worker_changed = self.controller.poll();
        let api_changed = self.server.poll(&mut self.controller);
        if worker_changed || api_changed {
            self.server.publish(&mut self.controller);
        }
        if api_changed || self.last_save.elapsed() >= Duration::from_millis(500) {
            if let Err(error) = self.controller.autosave() {
                eprintln!("[store] {error}");
            }
            self.keep_awake.set(self.controller.work_in_progress() > 0);
            self.last_save = Instant::now();
        }
        !self.server.shutdown_requested()
    }

    pub fn work_in_progress(&self) -> usize {
        self.controller.work_in_progress()
    }

    pub fn request_stop(&mut self) {
        self.server.request_shutdown();
    }

    /// Saves, stops the agents and releases the profile, in this order.
    pub fn finish(mut self) {
        if let Err(error) = self.controller.save() {
            eprintln!("[store] {error}");
        }
        self.controller.shutdown();
        self.keep_awake.set(false);
        drop(self.server);
    }
}

/// Runs the server without a window until it is asked to stop.
pub fn run_headless(mut runtime: HostRuntime) {
    while runtime.tick() {
        std::thread::sleep(Duration::from_millis(10));
    }
    runtime.finish();
}

#[must_use]
pub fn reachable(profile: &Profile) -> bool {
    std::os::unix::net::UnixStream::connect(profile.socket_path()).is_ok()
}

/// Starts a program that outlives this process and is no child of it: the
/// server must keep running when its window closes, and a window must not
/// count as a process hosted by the server.
pub fn spawn_detached(program: &Path, args: &[&OsStr], log: Option<&Path>) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new("/bin/sh");
    // The log is a positional parameter, so the program inherits no variable for it.
    command
        .arg("-c")
        .arg("log=$1; shift; \"$@\" </dev/null >>\"$log\" 2>&1 &")
        .arg("akerflux-launch")
        .arg(log.unwrap_or(Path::new("/dev/null")))
        .arg(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // A session of its own: closing the terminal sends it no hangup.
    // SAFETY: setsid is async-signal-safe and uses no memory of the parent.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("the launcher exited with {status}")))
    }
}

/// Whether no server holds the profile any more: it has saved and let go.
#[must_use]
pub fn stopped(profile: &Profile) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(file) = std::fs::File::open(profile.lock_path()) else {
        return true;
    };
    // SAFETY: flock operates on the open descriptor only. The lock is
    // released when `file` closes at the end of this function.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) == 0 }
}

/// Starts the server of `profile` in the background unless one runs, then
/// waits for its socket. Returns whether it had to be started. A server with
/// a systemd user unit starts through it, so that `systemctl --user stop`
/// stops it again; a desktop window starts its own with the tray icon.
pub fn ensure_running(profile: &Profile, tray: bool) -> Result<bool, String> {
    if reachable(profile) {
        return Ok(false);
    }
    profile
        .ensure_dir()
        .map_err(|error| format!("could not create the profile directory: {error}"))?;
    let log = profile.host_log_path();
    let mut see = log.display().to_string();
    let unit = if tray { None } else { crate::server_startup::start_unit(profile.dir()) };
    match unit {
        Some(Ok(unit)) => see = format!("journalctl --user -u {unit}"),
        unit => {
            if let Some(Err(error)) = unit {
                eprintln!("akerflux: {error}; starting the server directly");
            }
            let program = crate::build_info::program()
                .map_err(|error| format!("could not find the Akerflux executable: {error}"))?;
            let mut args: Vec<&OsStr> = vec![
                OsStr::new("--profile"),
                profile.dir().as_os_str(),
                OsStr::new("host"),
                OsStr::new("start"),
            ];
            if tray {
                args.push(OsStr::new("--tray"));
            }
            spawn_detached(&program, &args, Some(&log))
                .map_err(|error| format!("could not start the server: {error}"))?;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if reachable(profile) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("the server did not start within 30 seconds; see {see}"))
}

/// Joins the server's socket as the owner and passes standard input and
/// output through. `ssh HOST akerflux host relay` carries a window's API this
/// way, so the server needs no network listener of its own.
pub fn relay(profile: &Profile, start: bool) -> Result<(), String> {
    if std::env::var("AKERFLUX_CALLER").as_deref() == Ok("agent")
        || std::env::var_os("AKERFLUX_GRANT").is_some()
    {
        return Err("an agent cannot relay owner access".into());
    }
    if start {
        ensure_running(profile, false)?;
    }
    let stream = std::os::unix::net::UnixStream::connect(profile.socket_path()).map_err(|error| {
        format!(
            "no Akerflux server runs for {}: {error}",
            profile.dir().display()
        )
    })?;
    let token = crate::api::read_owner_token(profile).map_err(|error| error.to_string())?;
    let mut writer = stream
        .try_clone()
        .map_err(|error| format!("could not use the server connection: {error}"))?;
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|error| format!("could not use the server connection: {error}"))?,
    );
    let auth = json!({"jsonrpc": "2.0", "id": 0, "method": "auth", "params": {"token": token}});
    writeln!(writer, "{auth}").map_err(|error| error.to_string())?;
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("the server closed the connection: {error}"))?;
    let reply: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
    if reply.get("result").and_then(|result| result.get("authorized")) != Some(&json!(true)) {
        return Err("the server refused owner access to the relay".into());
    }
    let mut stdout = std::io::stdout().lock();
    let hello = json!({
        "jsonrpc": "2.0",
        "method": "relay",
        "params": {
            "build": BuildInfo::current(),
            "executable": crate::build_info::program().ok(),
            "profile": profile.dir(),
        }
    });
    writeln!(stdout, "{hello}").map_err(|error| error.to_string())?;
    stdout.flush().map_err(|error| error.to_string())?;
    let input = std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut writer);
        let _ = writer.shutdown(std::net::Shutdown::Write);
    });
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if stdout.write_all(&buffer).is_err() || stdout.flush().is_err() {
                    break;
                }
            }
        }
    }
    drop(input);
    Ok(())
}
