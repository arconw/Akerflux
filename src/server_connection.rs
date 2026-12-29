//! Manage a saved SSH connection independently of any window on that server.

use crate::link::SshTarget;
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

/// Checks the socket without starting a server. An SSH failure or a socket
/// permission failure is reported separately from an absent server.
pub fn running(target: &SshTarget) -> Result<bool, String> {
    match remote_json::<serde_json::Value>(target, &["--owner", "--json", "host", "status"]) {
        Ok(_) => Ok(true),
        Err(error) if error.code.as_deref() == Some("host_unavailable") => Ok(false),
        Err(error) => Err(error.message),
    }
}

pub fn startup(target: &SshTarget, choice: Option<bool>) -> Result<Startup, String> {
    let mut args = vec!["--json", "server", "startup"];
    if let Some(system) = choice {
        args.push(if system { "--system" } else { "--on-demand" });
    }
    ssh_json(target, &args)
}

pub fn start(target: &SshTarget) -> Result<(), String> {
    ssh_json::<serde_json::Value>(target, &["--owner", "--json", "host", "ensure"]).map(drop)
}

pub fn stop(target: &SshTarget, confirmed_instance: Option<&str>) -> Result<StopReply, String> {
    let mut args = vec!["--owner", "--json", "host", "stop", "--wait", "--check-work"];
    if let Some(instance) = confirmed_instance {
        args.extend(["--confirm-instance", instance]);
    }
    ssh_json(target, &args)
}

fn ssh_json<T: DeserializeOwned>(target: &SshTarget, args: &[&str]) -> Result<T, String> {
    remote_json(target, args).map_err(|error| error.message)
}

fn remote_json<T: DeserializeOwned>(target: &SshTarget, args: &[&str]) -> Result<T, Failure> {
    let failure = |message| Failure { code: None, message };
    let output = target
        .ssh_command()
        .args([
            "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
            "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4",
        ])
        .arg("--")
        .arg(&target.host)
        .arg(target.remote_command(args))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failure(format!("Could not run SSH: {error}")))?;
    if output.status.success() {
        return serde_json::from_slice(&output.stdout)
            .map_err(|error| failure(format!("{} gave no server state: {error}", target.host)));
    }

    if let Ok(detail) = serde_json::from_slice::<CommandError>(&output.stdout) {
        return Err(Failure { code: Some(detail.error.code), message: detail.error.message });
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    Err(failure(if message.is_empty() {
        format!("SSH command failed on {} ({})", target.host, output.status)
    } else {
        message.to_owned()
    }))
}
