//! Manage a saved SSH or WSL connection independently of any window on that server.

use crate::link::ServerTarget;
use crate::server_startup::Startup;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::process::Stdio;

#[derive(Debug, Deserialize)]
pub struct StopReply {
    pub stopping: bool,
    pub instance: Option<String>,
}

#[derive(Deserialize)]
struct CommandError {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
    message: String,
}

struct Failure {
    code: Option<String>,
    message: String,
}

/// Checks the socket without starting a server. An SSH or WSL failure or a
/// socket permission failure is reported separately from an absent server.
pub fn running(target: &ServerTarget) -> Result<bool, String> {
    match remote_json::<serde_json::Value>(target, &["--owner", "--json", "host", "status"]) {
        Ok(_) => Ok(true),
        Err(error) if error.code.as_deref() == Some("host_unavailable") => Ok(false),
        Err(error) => Err(error.message),
    }
}

pub fn startup(target: &ServerTarget, choice: Option<bool>) -> Result<Startup, String> {
    let mut args = vec!["--json", "server", "startup"];
    if let Some(system) = choice {
        args.push(if system { "--system" } else { "--on-demand" });
    }
    ssh_json(target, &args)
}

pub fn start(target: &ServerTarget) -> Result<(), String> {
    ssh_json::<serde_json::Value>(target, &["--owner", "--json", "host", "ensure"])?;
    target.keep_running();
    Ok(())
}

/// Whether a WSL distribution has Akerflux at all, so the window can offer to
/// install it.
pub fn installed(target: &ServerTarget) -> Result<bool, String> {
    let output = target
        .command(&[], &target.remote_command(&["--version"]))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not run wsl.exe: {error}"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        // The shell found no program.
        Some(127) => Ok(false),
        _ => {
            let text = [&output.stderr, &output.stdout].map(|bytes| crate::wsl::decode(bytes));
            let text = text.iter().map(|text| text.trim()).find(|text| !text.is_empty());
            Err(text.map_or_else(|| format!("{} failed ({})", target.label(), output.status), str::to_owned))
        }
    }
}

pub fn stop(target: &ServerTarget, confirmed_instance: Option<&str>) -> Result<StopReply, String> {
    let mut args = vec!["--owner", "--json", "host", "stop", "--wait", "--check-work"];
    if let Some(instance) = confirmed_instance {
        args.extend(["--confirm-instance", instance]);
    }
    ssh_json(target, &args)
}

fn ssh_json<T: DeserializeOwned>(target: &ServerTarget, args: &[&str]) -> Result<T, String> {
    remote_json(target, args).map_err(|error| error.message)
}

fn remote_json<T: DeserializeOwned>(target: &ServerTarget, args: &[&str]) -> Result<T, Failure> {
    let failure = |message| Failure { code: None, message };
    let options = [
        "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
        "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4", "--",
    ];
    let program = if target.wsl { "wsl.exe" } else { "SSH" };
    let output = target
        .command(&options, &target.remote_command(args))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failure(format!("Could not run {program}: {error}")))?;
    if output.status.success() {
        return serde_json::from_slice(&output.stdout)
            .map_err(|error| failure(format!("{} gave no server state: {error}", target.label())));
    }

    if let Ok(detail) = serde_json::from_slice::<CommandError>(&output.stdout) {
        return Err(Failure { code: Some(detail.error.code), message: detail.error.message });
    }
    let stderr = crate::wsl::decode(&output.stderr);
    let message = stderr.trim();
    Err(failure(if message.is_empty() {
        format!("{program} command failed on {} ({})", target.label(), output.status)
    } else {
        message.to_owned()
    }))
}
