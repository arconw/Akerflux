use crate::script_fields::Filled;
use crate::scripts::ScopedScript;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

#[derive(Default)]
pub(crate) struct ScriptRuns {
    index: Option<PathBuf>,
    entries: Vec<ScriptRun>,
    revision: u64,
    last_started: Option<String>,
}

struct ScriptRun {
    report: ScriptReport,
    process: Option<Process>,
}

struct Process {
    child: Child,
    output: JoinHandle<io::Result<()>>,
    #[cfg(windows)]
    _script_file: Option<tempfile::NamedTempFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScriptReport {
    pub id: String,
    pub key: String,
    pub name: String,
    pub command: String,
    pub workspace: PathBuf,
    pub started: DateTime<Utc>,
    pub finished: Option<DateTime<Utc>>,
    pub status: RunStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum RunStatus {
    Running,
    Exited(i32),
    Failed(String),
    Stopped,
}

impl RunStatus {
    pub fn running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn failed(&self) -> bool {
        matches!(self, Self::Exited(code) if *code != 0) || matches!(self, Self::Failed(_))
    }

    pub fn label(&self) -> String {
        match self {
            Self::Running => "Running".into(),
            Self::Exited(0) => "Succeeded".into(),
            Self::Exited(code) => format!("Exit code {code}"),
            Self::Failed(reason) => reason.clone(),
            Self::Stopped => "Stopped".into(),
        }
    }
}

impl ScriptRuns {
    pub fn load(&mut self, profile: &Path) {
        let index = profile.join("script-runs.json");
        if let Ok(bytes) = std::fs::read(&index)
            && let Ok(reports) = serde_json::from_slice::<Vec<ScriptReport>>(&bytes)
        {
            self.entries = reports.into_iter()
                .filter(|report| report.id.starts_with("run-")
                    && report.id.ends_with(".log")
                    && Path::new(&report.id).file_name().is_some_and(|name| name == report.id.as_str()))
                .map(|mut report| {
                    if report.status.running() {
                        report.status = RunStatus::Stopped;
                        report.finished = Some(Utc::now());
                    }
                    ScriptRun { report, process: None }
                })
                .collect();
        }
        self.index = Some(index);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A window's copy of the server's runs: reports only, no processes.
    pub fn mirror(&mut self, mirror: &crate::desktop_sync::ScriptsMirror) {
        self.entries = mirror
            .reports
            .iter()
            .map(|report| ScriptRun { report: report.clone(), process: None })
            .collect();
        self.index = mirror.index.clone();
        self.last_started = mirror.last_started.clone();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn index(&self) -> Option<&Path> {
        self.index.as_deref()
    }

    pub fn reports(&self) -> impl Iterator<Item = &ScriptReport> {
        self.entries.iter().map(|run| &run.report)
    }

    pub fn last_started(&self) -> Option<&str> {
        self.last_started.as_deref()
    }

    pub fn last_run(&self, key: &str) -> Option<&ScriptReport> {
        self.entries.iter().find(|run| run.report.key == key).map(|run| &run.report)
    }

    pub fn report(&self, id: &str) -> Option<&ScriptReport> {
        self.entries.iter().find(|run| run.report.id == id).map(|run| &run.report)
    }

    pub fn log_path(&self, report: &ScriptReport) -> Option<PathBuf> {
        Some(self.index.as_ref()?.parent()?.join("script-logs").join(&report.id))
    }

    pub fn running_in(&self) -> impl Iterator<Item = &Path> {
        self.entries.iter().filter(|run| run.process.is_some()).map(|run| run.report.workspace.as_path())
    }

    pub fn start(&mut self, workspace: &Path, entry: &ScopedScript, filled: &Filled) -> Result<PathBuf, String> {
        let key = entry.key();
        let script = &entry.script;
        if self.last_run(&key).is_some_and(|report| report.status.running()) {
            return Err(format!("“{}” is already running. Open its output from the script list.", script.name));
        }
        let profile = self.index.as_ref().and_then(|path| path.parent())
            .ok_or("The profile store is not configured for scripts.")?;
        let (log, process) = start_process(profile, workspace, filled)
            .map_err(|error| format!("Could not start “{}”: {error}", script.name))?;
        let id = log.file_name().unwrap().to_string_lossy().into_owned();
        self.entries.retain(|run| run.report.key != key);
        self.entries.push(ScriptRun {
            report: ScriptReport {
                id: id.clone(),
                key,
                name: script.name.clone(),
                command: filled.shown(),
                workspace: workspace.to_owned(),
                started: Utc::now(),
                finished: None,
                status: RunStatus::Running,
            },
            process: Some(process),
        });
        self.last_started = Some(id);
        self.changed();
        Ok(log)
    }

    /// Returns the IDs and workspaces of scripts that exited since the previous poll.
    pub fn poll(&mut self) -> Vec<(String, PathBuf)> {
        let mut finished = Vec::new();
        for run in &mut self.entries {
            let Some(process) = run.process.as_mut() else { continue };
            // Leave the child waitable until its last output has been written.
            if !process.output.is_finished() {
                continue;
            }
            let status = match process.child.try_wait() {
                Ok(None) => continue,
                Ok(Some(status)) => status.code().map_or_else(
                    || RunStatus::Failed(status.to_string()),
                    RunStatus::Exited,
                ),
                Err(error) => {
                    let _ = stop_child(&mut process.child);
                    RunStatus::Failed(error.to_string())
                }
            };
            let process = run.process.take().unwrap();
            let status = match process.output.join() {
                Ok(Ok(())) => status,
                Ok(Err(error)) => RunStatus::Failed(format!("Could not save output: {error}")),
                Err(_) => RunStatus::Failed("Could not save output".into()),
            };
            run.report.status = status;
            run.report.finished = Some(Utc::now());
            finished.push((run.report.id.clone(), run.report.workspace.clone()));
        }
        if !finished.is_empty() {
            self.changed();
        }
        finished
    }

    pub fn stop(&mut self, id: &str) -> io::Result<Option<PathBuf>> {
        let Some(run) = self.entries.iter_mut().find(|run| run.report.id == id) else {
            return Ok(None);
        };
        let Some(process) = run.process.as_mut() else {
            return Ok(None);
        };
        stop_child(&mut process.child)?;
        run.process = None;
        run.report.status = RunStatus::Stopped;
        run.report.finished = Some(Utc::now());
        let workspace = run.report.workspace.clone();
        self.changed();
        Ok(Some(workspace))
    }

    pub fn shutdown(&mut self) {
        let ids = self.entries.iter().filter(|run| run.process.is_some())
            .map(|run| run.report.id.clone()).collect::<Vec<_>>();
        for id in ids {
            let _ = self.stop(&id);
        }
    }

    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(index) = &self.index {
            let reports = self.entries.iter().map(|run| &run.report).collect::<Vec<_>>();
            if let Err(error) = crate::scripts::write_json_atomic(index, &reports) {
                eprintln!("[scripts] {error}");
            }
        }
    }
}

impl Drop for ScriptRuns {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn start_process(profile: &Path, workspace: &Path, filled: &Filled) -> io::Result<(PathBuf, Process)> {
    let script = filled.script();
    let log_dir = profile.join("script-logs");
    std::fs::create_dir_all(&log_dir)?;
    let log = tempfile::Builder::new().prefix("run-").suffix(".log").tempfile_in(log_dir)?;
    let (reader, writer) = io::pipe()?;
    let stderr = writer.try_clone()?;
    #[cfg(unix)]
    let mut command = {
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(crate::system_terminal::script_shell());
        command.arg("-c").arg(script);
        // A new session gives the script its own process group and no controlling terminal.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command
    };
    #[cfg(windows)]
    let (mut command, script_file) = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let (mut command, file) = crate::system_terminal::windows_script(Some(&script), false, &filled.env)?;
        command.creation_flags(CREATE_NO_WINDOW);
        (command, file)
    };
    let (file, log) = log.keep()?;
    let child = command
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(stderr)
        .spawn();
    // Drop the parent's write handles so the reader sees EOF when the script exits.
    drop(command);
    match child {
        Ok(mut child) => {
            let output = std::thread::Builder::new()
                .name("script-output".into())
                .spawn(move || clean_output(reader, file));
            match output {
                Ok(output) => Ok((log, Process {
                    child, output,
                    #[cfg(windows)]
                    _script_file: script_file,
                })),
                Err(error) => {
                    let _ = stop_child(&mut child);
                    let _ = std::fs::remove_file(log);
                    Err(error)
                }
            }
        }
        Err(error) => {
            let _ = std::fs::remove_file(log);
            Err(error)
        }
    }
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    #[cfg(unix)]
    {
        if unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) } != 0 {
            child.kill()?;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let killed = Command::new("taskkill.exe")
            .args(["/F", "/T", "/PID"])
            .arg(child.id().to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !killed && child.try_wait()?.is_none() {
            child.kill()?;
        }
    }
    child.wait().map(|_| ())
}

/// Removes terminal control sequences even if a sequence spans multiple reads.
fn clean_output(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    enum State { Text, Escape, Intermediate, Csi, String, StringEscape }

    let mut state = State::Text;
    let mut buffer = [0; 16 * 1024];
    let mut cleaned = Vec::with_capacity(buffer.len());
    loop {
        let count = match input.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 { return Ok(()) }
        cleaned.clear();
        for &byte in &buffer[..count] {
            state = match (state, byte) {
                (State::String | State::StringEscape, 7) | (State::StringEscape, b'\\') => State::Text,
                (State::String | State::StringEscape, 27) => State::StringEscape,
                (State::String | State::StringEscape, _) => State::String,
                (_, 27) => State::Escape,
                (_, 24 | 26) => State::Text,
                (State::Escape, b'[') => State::Csi,
                (State::Escape, b']' | b'P' | b'X' | b'^' | b'_') => State::String,
                (State::Escape | State::Intermediate, 0x20..=0x2f) => State::Intermediate,
                (State::Csi, 0x20..=0x3f) => State::Csi,
                (State::Text, b'\n' | b'\t' | 0x20..=0x7e | 0x80..=0xff) => {
                    cleaned.push(byte);
                    State::Text
                }
                (_, b'\n') => {
                    cleaned.push(byte);
                    State::Text
                }
                _ => State::Text,
            };
        }
        output.write_all(&cleaned)?;
    }
}
