//! What a window finds out when it lost its server or could not reach it:
//! whether the machine answers, whether the server runs there, and the
//! server's log. The report goes to a file on the window's computer, for a
//! person or an agent to read, with tokens and keys taken out.

use crate::api::Profile;
use crate::build_info::BuildInfo;
use crate::link::ServerTarget;
use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Lines of a log that a report keeps.
const LOG_LINES: usize = 150;
const SSH_TIMEOUT: Duration = Duration::from_secs(25);

/// The server a window lost.
pub enum Server<'a> {
    Local(&'a Profile),
    /// `profile` is the server's profile folder there, when the window knows it.
    Remote { target: &'a ServerTarget, profile: Option<&'a Path> },
}

#[derive(Clone, Debug, Default)]
pub struct Finding {
    /// What happened, in one sentence for the dialog.
    pub status: String,
    /// Why the server's own logs are missing; empty when they were read.
    pub not_fetched: String,
    /// The report, as written to `path`.
    pub text: String,
    pub path: PathBuf,
}

/// Checks the server and writes the report to `path`. `label` names the
/// server, `lost` says when and why the window lost it.
#[must_use]
pub fn check(server: &Server<'_>, label: &str, lost: &str, window_log: Option<&Path>, path: &Path) -> Finding {
    let build = BuildInfo::current();
    let mut report = format!(
        "# Akerflux connection report\n\nWritten: {}\nWindow: this computer, Akerflux {} {} ({}), process {}\nServer: {}\nLost: {lost}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z"),
        build.version,
        build.short_commit(),
        build.kind,
        std::process::id(),
        match server {
            Server::Local(profile) => format!("this computer, profile {}", profile.dir().display()),
            Server::Remote { target, .. } if target.wsl => format!("WSL distribution {} of this computer", target.host),
            Server::Remote { .. } => format!("{label} over SSH"),
        },
    );
    let (status, not_fetched, details) = match server {
        Server::Local(profile) => check_local(profile),
        Server::Remote { target, profile } if target.wsl => check_wsl(target, *profile, label),
        Server::Remote { target, profile } => check_ssh(target, *profile, label),
    };
    report.push_str(&format!("Finding: {status}\n\n{details}"));
    if !not_fetched.is_empty() {
        report.push_str(&format!(
            "\n## Not fetched\n\nThe server's logs could not be fetched: {not_fetched}. This file has what this computer knows.\n"
        ));
    }
    if let Some(log) = window_log.and_then(|log| tail_file(log, 40)) {
        report.push_str(&format!("\n## This window's log, last lines\n\n{log}\n"));
    }
    let text = redact(&report);
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(path, &text));
    let status = match written {
        Ok(()) => status,
        Err(error) => format!("{status} The report could not be saved: {error}."),
    };
    Finding { status, not_fetched, text, path: path.to_owned() }
}

#[cfg(not(unix))]
fn check_local(_profile: &Profile) -> (String, String, String) {
    let status = "This computer runs no Akerflux server.".to_owned();
    (status.clone(), status, String::new())
}

#[cfg(unix)]
fn check_local(profile: &Profile) -> (String, String, String) {
    let mut details = String::from("## Checks\n\n");
    let answers = crate::host::reachable(profile);
    details.push_str(&format!("Server socket {}: {}\n", profile.socket_path().display(), if answers { "answers" } else { "no answer" }));
    let status = if answers {
        "The server on this computer answers again; the window reconnects.".to_owned()
    } else {
        "No Akerflux server runs for this profile on this computer: it stopped or ended.".to_owned()
    };
    let log = profile.host_log_path();
    let mut not_fetched = String::new();
    match tail_file(&log, LOG_LINES) {
        Some(lines) => details.push_str(&format!("\n## Server log {}, last lines\n\n{lines}\n", log.display())),
        None => not_fetched = format!("{} does not exist", log.display()),
    }
    let unit = format!("{}.service", crate::server_startup::unit_name(profile.dir()));
    if let Some(journal) = journal_here(&unit) {
        details.push_str(&format!("\n## Journal of {unit}\n\n{journal}\n"));
        not_fetched.clear();
    }
    (status, not_fetched, details)
}

/// The journal of the server's service, when systemd starts it.
#[cfg(unix)]
fn journal_here(unit: &str) -> Option<String> {
    let output = Command::new("journalctl")
        .args(["--user", "-u", unit, "-n", "100", "--no-pager", "-o", "short-iso"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty() && !text.starts_with("-- No entries --")).then_some(text)
}

fn check_ssh(target: &ServerTarget, profile: Option<&Path>, label: &str) -> (String, String, String) {
    let mut details = String::from("## Checks\n\n");
    let config = ssh_config(target);
    let address = config.as_ref().and_then(|config| config.address.clone());
    if let Some(config) = &config {
        details.push_str(&format!("ssh -G {}: {}\n", target.host, config.summary));
    }
    if let Some((host, port)) = &address {
        let started = Instant::now();
        match tcp_answers(host, *port) {
            Ok(()) => details.push_str(&format!("TCP {host}:{port}: answers in {} ms\n", started.elapsed().as_millis())),
            Err(error) => {
                details.push_str(&format!("TCP {host}:{port}: {error}\n"));
                let status = format!(
                    "{label} does not answer at {host}:{port}: the machine may be off, asleep or off the network."
                );
                return (status, format!("{label} does not answer"), details);
            }
        }
    }
    match probe(target, profile) {
        Err(error) => {
            details.push_str(&format!("SSH: {error}\n"));
            let status = if address.is_some() {
                format!("{label} answers, but SSH failed: {error}")
            } else {
                format!("SSH to {label} failed: {error}")
            };
            (status, format!("SSH to {label} failed"), details)
        }
        Ok(output) => {
            details.push_str("SSH: works\n");
            details.push_str(&format!("\n## From {label}\n\n{output}\n"));
            let (status, not_fetched) = read_probe(&output, label, "over SSH");
            (status, not_fetched, details)
        }
    }
}

fn check_wsl(target: &ServerTarget, profile: Option<&Path>, label: &str) -> (String, String, String) {
    let mut details = format!("## Checks\n\nwsl --list --verbose:\n{}\n", crate::wsl::state());
    match probe(target, profile) {
        Err(error) => {
            details.push_str(&format!("WSL: {error}\n"));
            (format!("WSL could not run a command in {}: {error}", target.host), format!("{label} did not answer"), details)
        }
        Ok(output) => {
            details.push_str("WSL: works\n");
            details.push_str(&format!("\n## From {label}\n\n{output}\n"));
            let (status, not_fetched) = read_probe(&output, label, "through WSL");
            (status, not_fetched, details)
        }
    }
}

/// What the machine's answer to [`probe`] says, and which log is missing.
fn read_probe(output: &str, label: &str, route: &str) -> (String, String) {
    let found = |mark: &str| output.contains(mark);
    let status = if found("AKERFLUX-STATUS 0") {
        format!("The server on {label} runs; the window lost its connection to it and tries again.")
    } else if found("\"kind\"") {
        format!("Akerflux is installed on {label}, but its server is not running there.")
    } else {
        format!("{label} answers {route}, but Akerflux was not found there.")
    };
    let not_fetched = if found("== server log") { String::new() } else { format!("no server log was found on {label}") };
    (status, not_fetched)
}

struct SshConfig {
    summary: String,
    /// Host and port to try, unless a proxy stands between.
    address: Option<(String, u16)>,
}

fn ssh_config(target: &ServerTarget) -> Option<SshConfig> {
    let mut command = target.ssh_command();
    let output = command.arg("-G").arg(&target.host).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix(' ')))
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "none")
    };
    let host = value("hostname")?.to_owned();
    let port = value("port").and_then(|port| port.parse().ok()).unwrap_or(22);
    let proxy = value("proxyjump").or_else(|| value("proxycommand"));
    let summary = match proxy {
        Some(proxy) => format!("hostname {host}, port {port}, through {proxy}"),
        None => format!("hostname {host}, port {port}"),
    };
    Some(SshConfig { summary, address: proxy.is_none().then_some((host, port)) })
}

fn tcp_answers(host: &str, port: u16) -> Result<(), String> {
    let addresses = (host, port).to_socket_addrs().map_err(|error| format!("cannot resolve the name: {error}"))?;
    let mut last = "no address".to_owned();
    for address in addresses {
        match TcpStream::connect_timeout(&address, Duration::from_secs(4)) {
            Ok(_) => return Ok(()),
            Err(error) => last = error.to_string(),
        }
    }
    Err(last)
}

/// One SSH or WSL session that reads what the server's machine knows.
fn probe(target: &ServerTarget, profile: Option<&Path>) -> Result<String, String> {
    let profile_dir = match profile {
        Some(path) => shell_path(&path.display().to_string()),
        None if !target.profile.is_empty() => shell_path(&target.profile),
        None => "\"$HOME\"/.akerflux".to_owned(),
    };
    let script = format!(
        "echo '== machine'; uname -a; uptime; \
         echo '== akerflux build'; {build} 2>&1; \
         echo '== server status'; {status} 2>&1; echo \"AKERFLUX-STATUS $?\"; \
         p={profile_dir}; for f in \"$p/local/host.log\" \"$p/host.log\"; do \
           if [ -f \"$f\" ]; then echo \"== server log $f, last lines\"; tail -n {LOG_LINES} \"$f\"; break; fi; done; \
         if command -v journalctl >/dev/null 2>&1; then echo '== journal of the Akerflux services'; \
           journalctl --user -u 'akerflux-server*' -n 100 --no-pager -o short-iso 2>&1 | tail -n 100; fi",
        build = target.remote_command(&["--json", "build"]),
        status = target.remote_command(&["--json", "host", "status"]),
    );
    let program = if target.wsl { "wsl.exe" } else { "ssh" };
    let mut child = target
        .command(&["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"], &script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start {program}: {error}"))?;
    let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stdout) = stdout.as_mut() {
            let _ = stdout.read_to_string(&mut text);
        }
        text
    });
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });
    let deadline = Instant::now() + SSH_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer within {} seconds", SSH_TIMEOUT.as_secs()));
            }
        }
    };
    let output = reader.join().unwrap_or_default();
    let errors = errors.join().unwrap_or_default();
    // ssh itself fails with 255; the script's own status does not matter. A
    // script that wsl.exe could not run prints nothing of it.
    let failed = if target.wsl { !output.contains("== machine") } else { status.code() == Some(255) };
    if failed {
        let said = if target.wsl && errors.trim().is_empty() { &output } else { &errors };
        let line = said.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("it failed");
        return Err(line.trim().replace('\0', ""));
    }
    Ok(output.trim_end().to_owned())
}

/// A path for a remote shell: quoted, with `~/` left to the shell.
fn shell_path(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", shell_words::quote(rest)),
        None => shell_words::quote(path).into_owned(),
    }
}

fn tail_file(path: &Path, lines: usize) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    // The end of a long log is what matters.
    let start = bytes.len().saturating_sub(256 * 1024);
    let text = String::from_utf8_lossy(&bytes[start..]);
    let all: Vec<&str> = text.lines().collect();
    Some(all[all.len().saturating_sub(lines)..].join("\n"))
}

/// Takes tokens, keys and passwords out of text that a person may hand to an
/// agent.
#[must_use]
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for line in text.lines() {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_key = true;
            out.push_str("[private key redacted]\n");
            continue;
        }
        if in_key {
            in_key = !(line.contains("-----END") && line.contains("PRIVATE KEY"));
            continue;
        }
        out.push_str(&redact_line(line));
        out.push('\n');
    }
    out
}

const SECRET_NAMES: [&str; 10] =
    ["token", "secret", "password", "passwd", "api_key", "apikey", "api-key", "authorization", "cookie", "grant"];

fn redact_line(line: &str) -> String {
    // `Bearer value`, and long opaque words that look like keys.
    let mut line = {
        let mut out = String::with_capacity(line.len());
        let mut bearer = false;
        for (index, word) in line.split(' ').enumerate() {
            if index > 0 {
                out.push(' ');
            }
            if bearer && !word.is_empty() {
                out.push_str("[redacted]");
                bearer = false;
                continue;
            }
            bearer = word.eq_ignore_ascii_case("bearer");
            out.push_str(&redact_opaque(word));
        }
        out
    };
    // `name=value`, `name: value` and `"name": "value"` for secret names.
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for name in SECRET_NAMES {
        let mut from = 0;
        while let Some(found) = lower[from..].find(name) {
            let mut index = from + found + name.len();
            from = index;
            while index < bytes.len() && matches!(bytes[index], b'"' | b'\'' | b' ') {
                index += 1;
            }
            if index >= bytes.len() || !matches!(bytes[index], b'=' | b':') {
                continue;
            }
            index += 1;
            while index < bytes.len() && matches!(bytes[index], b' ' | b'"' | b'\'') {
                index += 1;
            }
            let end = bytes[index..]
                .iter()
                .position(|byte| matches!(byte, b' ' | b'"' | b'\'' | b',' | b'}' | b';'))
                .map_or(bytes.len(), |offset| index + offset);
            if end > index && &lower[index..end] != "[redacted]" {
                cuts.push((index, end));
            }
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut last_start = usize::MAX;
    for (start, end) in cuts.into_iter().rev() {
        if end <= last_start && line.is_char_boundary(start) && line.is_char_boundary(end) {
            line.replace_range(start..end, "[redacted]");
            last_start = start;
        }
    }
    line
}

/// Parts of a word, between `/` and quotes, of 32 or more key characters with
/// letters and digits mixed.
fn redact_opaque(word: &str) -> String {
    let keyish = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '-' | '.');
    let mut out = String::with_capacity(word.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let letters = run.chars().any(|c| c.is_ascii_alphabetic());
        let digits = run.chars().any(|c| c.is_ascii_digit());
        if run.len() >= 32 && letters && digits && !is_uuid(run) {
            out.push_str("[redacted]");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in word.chars() {
        if keyish(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Session and chat ids help to read a log and are no secrets.
fn is_uuid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|part| part.chars().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_report_keeps_no_tokens_or_keys() {
        let text = "auth {\"token\": \"abc123secretvalue\"}\nAKERFLUX_GRANT=af_grant_0123456789abcdef0123456789abcdef\n\
                    password: hunter2\nAuthorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload\n\
                    -----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----\n\
                    path /home/user/.akerflux/host.log stays, build a65e0fa2b3 stays\n\
                    key sk-proj-AbCdEf0123456789AbCdEf0123456789xyz";
        let clean = redact(text);
        for secret in ["abc123secretvalue", "0123456789abcdef0123456789abcdef", "hunter2", "eyJhbGci", "b3BlbnNzaC1rZXkt", "sk-proj-AbCdEf"] {
            assert!(!clean.contains(secret), "{secret} stays in:\n{clean}");
        }
        assert!(clean.contains("/home/user/.akerflux/host.log stays, build a65e0fa2b3 stays"), "{clean}");
        assert!(clean.contains("[private key redacted]"));
    }

    #[test]
    fn a_local_server_that_stopped_is_reported_with_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::new(dir.path().join("profile"));
        std::fs::create_dir_all(profile.dir()).unwrap();
        std::fs::write(profile.host_log_path(), "starting\n[host] panicked at src/x.rs: token=abcdef\n").unwrap();
        let path = dir.path().join("report.log");
        let finding = check(&Server::Local(&profile), "This computer", "12:00:01, the server closed the connection", None, &path);
        assert!(finding.status.contains("No Akerflux server runs"), "{}", finding.status);
        assert!(finding.not_fetched.is_empty());
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, finding.text);
        assert!(written.contains("panicked at src/x.rs") && written.contains("the server closed the connection"));
        assert!(!written.contains("abcdef"));
    }

    #[test]
    fn a_machine_that_does_not_answer_is_named_and_the_report_says_so() {
        let dir = tempfile::tempdir().unwrap();
        // A port that nothing listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let config = dir.path().join("ssh_config");
        std::fs::write(&config, format!("Host offline\n  HostName 127.0.0.1\n  Port {port}\n")).unwrap();
        let target = ServerTarget {
            host: "offline".into(),
            ssh: vec!["ssh".into(), "-F".into(), config.display().to_string()],
            ..ServerTarget::default()
        };
        if Command::new("ssh").arg("-V").output().is_err() {
            return;
        }
        let path = dir.path().join("report.log");
        let finding = check(&Server::Remote { target: &target, profile: None }, "offline", "lost", None, &path);
        assert!(finding.status.contains(&format!("offline does not answer at 127.0.0.1:{port}")), "{}", finding.status);
        assert!(finding.text.contains("The server's logs could not be fetched"), "{}", finding.text);
    }
}
