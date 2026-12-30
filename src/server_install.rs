//! Installs and updates an Akerflux server, over SSH, in WSL or on the machine itself.
//!
//! The install writes a record next to the executable that says how it was
//! made: this window's executable, a release file, or a source checkout with
//! its ref and features. An update goes the same way, checks that the new
//! build starts and answers, and keeps the old one when it does not.

use crate::build_info::BuildInfo;
use crate::link::ServerTarget;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

pub const DEFAULT_PROGRAM: &str = "~/.local/bin/akerflux";
pub const DEFAULT_REPO: &str = "https://github.com/arconw/akerflux.git";
pub const DEFAULT_SOURCE_DIR: &str = "~/.local/src/akerflux";
pub const DEFAULT_RELEASES: &str = "https://github.com/arconw/akerflux/releases/latest/download";
pub const SERVER_FEATURES: &str = "server";

/// How a server was installed, so an update can go the same way.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Method {
    /// A copy of a window's executable for the same system.
    #[default]
    Copy,
    /// A release file for the server's system.
    Release { url: String },
    /// A Git checkout built on the server.
    Source { repo: String, dir: String, git_ref: String, features: String },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InstallRecord {
    #[serde(flatten)]
    pub method: Method,
    pub program: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub build: Option<BuildInfo>,
    /// The systemd user unit that started the server at the last install or update.
    #[serde(default)]
    pub service: Option<String>,
}

/// Where commands run: on the server over SSH or in WSL, or here.
pub enum Shell {
    Remote(ServerTarget),
    Here,
}

impl Shell {
    fn label(&self) -> String {
        match self {
            Self::Remote(target) => target.label(),
            Self::Here => "this computer".into(),
        }
    }

    /// Runs a POSIX shell script and returns its standard output.
    pub fn run(&self, script: &str) -> Result<String, String> {
        self.run_with_input(script, None)
    }

    fn run_with_input(&self, script: &str, input: Option<&Path>) -> Result<String, String> {
        let mut command = match self {
            Self::Remote(target) if target.wsl => target.command(&[], script),
            // The login shell over SSH may be any shell, so sh gets the script.
            Self::Remote(target) => target.command(&["-T"], &format!("sh -c {}", shell_words::quote(script))),
            Self::Here => {
                let mut command = std::process::Command::new("/bin/sh");
                command.arg("-c").arg(script);
                command
            }
        };
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not run a command on {}: {error}", self.label()))?;
        if let Some(path) = input {
            let mut stdin = child.stdin.take().ok_or("no input")?;
            let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
            std::io::copy(&mut file, &mut stdin).map_err(|error| error.to_string())?;
            stdin.flush().map_err(|error| error.to_string())?;
        }
        let output = child.wait_with_output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!(
                "{} failed on {}: {}",
                script.lines().next().unwrap_or("a command"),
                self.label(),
                stderr.trim()
            ))
        }
    }

    /// Copies a local file to `remote` (a shell word such as `~/x`).
    pub fn upload(&self, local: &Path, remote: &str) -> Result<(), String> {
        let script = format!("mkdir -p \"$(dirname {remote})\" && cat > {remote} && chmod 755 {remote}");
        self.run_with_input(&script, Some(local)).map(drop)
    }
}

/// A path for a remote shell: `~/` stays unquoted so the shell expands it.
#[must_use]
pub fn shell_path(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", shell_words::quote(rest)),
        None => shell_words::quote(path).into_owned(),
    }
}

/// The Rust target of a machine from `uname -s` and `uname -m`.
#[must_use]
pub fn target_triple(os: &str, arch: &str) -> Option<String> {
    let arch = match arch.trim() {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        _ => return None,
    };
    match os.trim() {
        "Linux" => Some(format!("{arch}-unknown-linux-gnu")),
        "Darwin" => Some(format!("{arch}-apple-darwin")),
        _ => None,
    }
}

/// How an install leaves the start of the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartWith {
    /// The choice the server's profile keeps, else with the system.
    #[default]
    Saved,
    System,
    OnDemand,
    /// As it is: what updates do.
    Unchanged,
}

impl StartWith {
    fn flag(self) -> &'static str {
        match self {
            Self::Saved => "--apply",
            Self::System => "--system",
            Self::OnDemand => "--on-demand",
            Self::Unchanged => "",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct InstallOptions {
    pub program: String,
    pub profile: String,
    pub method: Method,
    pub startup: StartWith,
}

impl InstallOptions {
    fn program(&self) -> String {
        if self.program.trim().is_empty() {
            DEFAULT_PROGRAM.into()
        } else {
            self.program.trim().into()
        }
    }

    fn command(&self, program: &str, tail: &str) -> String {
        let mut words = shell_path(program);
        if !self.profile.trim().is_empty() {
            words.push_str(" --profile ");
            words.push_str(&shell_path(self.profile.trim()));
        }
        words.push(' ');
        words.push_str(tail);
        words
    }
}

/// Puts a new build at `<program>.new`, by the given method.
fn stage(shell: &Shell, options: &InstallOptions, report: &mut Vec<String>) -> Result<(), String> {
    let program = options.program();
    let staged = shell_path(&format!("{program}.new"));
    match &options.method {
        Method::Copy => {
            let platform = shell.run("uname -s; uname -m")?;
            let mut lines = platform.lines();
            let target = target_triple(lines.next().unwrap_or(""), lines.next().unwrap_or(""))
                .ok_or_else(|| format!("unknown system on {}: {platform}", shell.label()))?;
            let current = BuildInfo::current();
            if target != current.target {
                return Err(format!(
                    "the server runs {target} and this build is {}; install from a release or from source there",
                    current.target
                ));
            }
            let executable = crate::build_info::program().map_err(|error| error.to_string())?;
            let executable = copy_source(installed_kind(shell, &program).as_deref(), &executable)?;
            report.push(format!("copying {} to {}", executable.display(), shell.label()));
            shell.upload(&executable, &staged)?;
        }
        Method::Release { url } => {
            let platform = shell.run("uname -s; uname -m")?;
            let mut lines = platform.lines();
            let target = target_triple(lines.next().unwrap_or(""), lines.next().unwrap_or(""))
                .ok_or_else(|| format!("unknown system on {}: {platform}", shell.label()))?;
            let base = if url.trim().is_empty() { DEFAULT_RELEASES } else { url.trim() };
            let file = format!("{}/akerflux-server-{target}.tar.gz", base.trim_end_matches('/'));
            report.push(format!("downloading {file}"));
            // A small distribution may have only one of the two.
            let script = format!(
                "set -e; dir=$(mktemp -d); \
                 if command -v curl >/dev/null; then curl -fsSL {file} -o \"$dir/a.tar.gz\"; \
                 else wget -qO \"$dir/a.tar.gz\" {file}; fi; \
                 tar -xzf \"$dir/a.tar.gz\" -C \"$dir\"; mkdir -p \"$(dirname {staged})\"; \
                 install -m 755 \"$dir/akerflux\" {staged}; rm -rf \"$dir\"",
                file = shell_words::quote(&file),
            );
            shell.run(&script)?;
        }
        Method::Source { repo, dir, git_ref, features } => {
            let dir = shell_path(dir);
            report.push(format!("building {git_ref} with features {features} from {repo}"));
            let script = format!(
                "set -e; [ -r \"$HOME/.cargo/env\" ] && . \"$HOME/.cargo/env\"; \
                 if [ ! -d {dir}/.git ]; then git clone {repo} {dir}; fi; cd {dir}; \
                 git fetch --tags origin; git checkout {git_ref}; \
                 if git symbolic-ref -q HEAD >/dev/null; then git pull --ff-only; fi; \
                 cargo build --release --locked --bin akerflux --no-default-features --features {features}; \
                 mkdir -p \"$(dirname {staged})\"; install -m 755 target/release/akerflux {staged}",
                repo = shell_words::quote(repo),
                git_ref = shell_words::quote(git_ref),
                features = shell_words::quote(features),
            );
            shell.run(&script)?;
        }
    }
    Ok(())
}

/// Whether the program installed there is a `desktop` or a `server` build.
fn installed_kind(shell: &Shell, program: &str) -> Option<String> {
    let output = shell.run(&format!("{} --json build 2>/dev/null", shell_path(program))).ok()?;
    serde_json::from_str::<BuildInfo>(output.trim()).ok().map(|build| build.kind)
}

/// Where a build installs its server-only twin: `lib/akerflux` beside `bin`,
/// or the executable's own folder.
fn server_builds_beside(executable: &Path) -> Vec<std::path::PathBuf> {
    let Some(dir) = executable.parent() else { return Vec::new() };
    let mut found = Vec::new();
    if let Some(prefix) = dir.parent() {
        found.push(prefix.join("lib/akerflux/akerflux-server"));
    }
    found.push(dir.join("akerflux-server"));
    found
}

/// What a copy puts on the server. A server keeps its kind of build: a
/// server-only one gets the server-only twin of this build, never the window.
fn copy_source(installed: Option<&str>, executable: &Path) -> Result<std::path::PathBuf, String> {
    let current = BuildInfo::current();
    let Some(kind) = installed.filter(|kind| *kind != current.kind) else {
        return Ok(executable.to_owned());
    };
    let keep = "the old build stays";
    if kind != "server" {
        return Err(format!("the server runs a {kind} build and this is a {} build; {keep}", current.kind));
    }
    let path = server_builds_beside(executable).into_iter().find(|path| path.is_file()).ok_or_else(|| {
        format!(
            "the server runs a server-only build and there is none beside {}; {keep}. \
             Install Akerflux with install.sh, which builds both, or update the server \
             with `akerflux server install HOST --from release` or `--from source`",
            executable.display()
        )
    })?;
    let build = std::process::Command::new(&path)
        .args(["--json", "build"])
        .output()
        .ok()
        .and_then(|output| serde_json::from_slice::<BuildInfo>(&output.stdout).ok())
        .filter(|build| build.kind == "server" && build.target == current.target)
        .ok_or_else(|| format!("{} is not a server-only build for {}; {keep}", path.display(), current.target))?;
    if build.commit != current.commit {
        return Err(format!(
            "{} is build {} and this one is {}; install Akerflux again to build both; {keep}",
            path.display(),
            build.short_commit(),
            current.short_commit()
        ));
    }
    Ok(path)
}

/// Sets up how the server starts with the build now in place, and returns
/// the systemd unit that starts it, if one does.
fn set_startup(shell: &Shell, options: &InstallOptions, report: &mut Vec<String>) -> Option<String> {
    let tail = format!("--json server startup {}", options.startup.flag());
    match shell.run(&options.command(&options.program(), tail.trim_end())) {
        Ok(output) => {
            let startup = serde_json::from_str::<crate::server_startup::Startup>(output.trim()).ok()?;
            report.push(startup.description.clone());
            startup.unit
        }
        Err(error) => {
            report.push(format!("the start with the system is unchanged: {error}"));
            None
        }
    }
}

/// Swaps the staged build in, sets up how it starts, restarts the server and
/// checks that it answers with the new build. Puts the old build back when it
/// does not. Returns the build and the unit that starts the server.
fn swap_and_restart(
    shell: &Shell,
    options: &InstallOptions,
    report: &mut Vec<String>,
) -> Result<(BuildInfo, Option<String>), String> {
    let program = options.program();
    let current = shell_path(&program);
    let staged = shell_path(&format!("{program}.new"));
    let old = shell_path(&format!("{program}.old"));
    // A build that cannot even start on that system never replaces the old one.
    let version = shell
        .run(&format!("{staged} --version"))
        .map_err(|error| format!("the new build does not start there, the old one stays: {error}"))?;
    report.push(format!("the new build starts: {}", version.trim()));
    shell.run(&format!(
        "set -e; if [ -e {current} ]; then cp -p {current} {old}; fi; mv -f {staged} {current}"
    ))?;
    let service = set_startup(shell, options, report);
    let service = service.as_deref();
    let restart = |label: &str, report: &mut Vec<String>| -> Result<(), String> {
        report.push(label.to_owned());
        // The old server saves and lets go of the profile before the new one starts.
        let stop = options.command(&program, "--owner host stop --wait >/dev/null 2>&1 || true");
        match service {
            Some(unit) => shell
                .run(&format!("{stop}; systemctl --user restart {}", shell_words::quote(unit)))
                .map(drop),
            None => {
                let start = options.command(&program, "host relay --start </dev/null >/dev/null");
                shell.run(&format!("{stop}; {start}")).map(drop)
            }
        }
    };
    let check = || -> Result<BuildInfo, String> {
        let script = format!(
            "for i in 1 2 3 4 5 6 7 8 9 10; do {} && exit 0; sleep 1; done; exit 1",
            options.command(&program, "--json version 2>/dev/null"),
        );
        let output = shell.run(&script)?;
        let value: serde_json::Value = output
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str(line).ok())
            .ok_or("the server gave no answer")?;
        serde_json::from_value::<BuildInfo>(value.get("build").cloned().unwrap_or_default())
            .map_err(|_| "the server answered without its build".to_owned())
    };
    let staged_build = shell
        .run(&options.command(&program, "--json build"))
        .ok()
        .and_then(|output| serde_json::from_str::<BuildInfo>(output.trim()).ok());
    match restart("restarting the server", report).and_then(|()| check()) {
        Ok(build) if staged_build.as_ref().is_none_or(|staged| staged.commit == build.commit) => {
            report.push(format!("the server answers with build {}", build.short_commit()));
            Ok((build, service.map(str::to_owned)))
        }
        outcome => {
            let reason = match outcome {
                Ok(build) => format!("the server still answers with build {}", build.short_commit()),
                Err(error) => error,
            };
            report.push(format!("the new server failed ({reason}); putting the old build back"));
            shell.run(&format!("if [ -e {old} ]; then mv -f {old} {current}; fi"))?;
            restart("restarting the old server", report)?;
            Err(format!("the update failed and the old build runs again: {reason}"))
        }
    }
}

fn record_path(program: &str) -> String {
    shell_path(&format!("{program}.install.json"))
}

fn write_record(shell: &Shell, record: &InstallRecord) -> Result<(), String> {
    let json = serde_json::to_string_pretty(record).map_err(|error| error.to_string())?;
    let path = record_path(&record.program);
    shell
        .run(&format!("cat > {path} <<'AKERFLUX_RECORD'\n{json}\nAKERFLUX_RECORD"))
        .map(drop)
}

pub fn read_record(shell: &Shell, program: &str) -> Result<InstallRecord, String> {
    let program = if program.trim().is_empty() { DEFAULT_PROGRAM } else { program.trim() };
    let text = shell
        .run(&format!("cat {}", record_path(program)))
        .map_err(|_| format!("no install record at {program}.install.json; install the server with `akerflux server install` first"))?;
    serde_json::from_str(&text).map_err(|error| format!("the install record is unreadable: {error}"))
}

/// Installs the server of a WSL connection from the latest release. It starts
/// when a window connects: Windows starts no distribution by itself.
pub fn install_in_wsl(target: &ServerTarget) -> Result<Vec<String>, String> {
    let options = InstallOptions {
        program: target.program.trim().into(),
        profile: target.profile.trim().into(),
        method: Method::Release { url: String::new() },
        startup: StartWith::OnDemand,
    };
    let report = install(&Shell::Remote(target.clone()), &options)?;
    target.keep_running();
    Ok(report)
}

/// Installs a server and writes its record.
pub fn install(shell: &Shell, options: &InstallOptions) -> Result<Vec<String>, String> {
    let mut report = Vec::new();
    stage(shell, options, &mut report)?;
    let (build, service) = swap_and_restart(shell, options, &mut report)?;
    write_record(
        shell,
        &InstallRecord {
            method: options.method.clone(),
            program: options.program(),
            profile: options.profile.clone(),
            build: Some(build),
            service,
        },
    )?;
    report.push(format!("installed; the record is {}.install.json", options.program()));
    Ok(report)
}

/// Updates a server the way its record says it was installed. A copy takes
/// this build, as a server-only build for a server that has one; source
/// builds pull and build their ref again.
pub fn update(shell: &Shell, program: &str) -> Result<Vec<String>, String> {
    let record = read_record(shell, program)?;
    let options = InstallOptions {
        program: record.program.clone(),
        profile: record.profile.clone(),
        method: record.method.clone(),
        startup: StartWith::Unchanged,
    };
    let mut report = vec![format!("updating by {:?}", record.method)];
    stage(shell, &options, &mut report)?;
    let (build, service) = swap_and_restart(shell, &options, &mut report)?;
    write_record(shell, &InstallRecord { build: Some(build), service, ..record })?;
    Ok(report)
}

/// What a window does on "Update now": the recorded way when the server has a
/// record, otherwise a copy of this build in place of the program it runs.
pub fn update_from_window(shell: &Shell, program: &str, profile: &str) -> Result<Vec<String>, String> {
    let recorded = if program.trim().is_empty() { DEFAULT_PROGRAM } else { program.trim() };
    if read_record(shell, recorded).is_ok() {
        return update(shell, recorded);
    }
    // No record: replace the program that runs there. When the window names
    // none, that is the one where `server install` puts it, else on PATH.
    let program = if program.trim().is_empty() {
        let default = shell_path(DEFAULT_PROGRAM);
        let found = shell.run(&format!("if [ -x {default} ]; then echo default; else command -v akerflux || true; fi"))?;
        let found = if found.trim() == "default" { DEFAULT_PROGRAM.to_owned() } else { found };
        let found = found.trim();
        if found.is_empty() {
            return Err("akerflux is not on the server's PATH; install it with `akerflux server install`".into());
        }
        found.to_owned()
    } else {
        program.trim().to_owned()
    };
    let mut report = vec![format!("no install record; installing {program}")];
    // A Windows executable does not run there.
    let method = if cfg!(windows) { Method::Release { url: String::new() } } else { Method::Copy };
    report.extend(install(
        shell,
        &InstallOptions { program, profile: profile.to_owned(), method, startup: StartWith::Unchanged },
    )?);
    Ok(report)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_build_that_does_not_start_never_replaces_the_working_one() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("akerflux");
        script(&program, "echo old");
        script(&dir.path().join("akerflux.new"), "exit 1");
        let options = InstallOptions { program: program.display().to_string(), ..Default::default() };
        let mut report = Vec::new();
        let error = swap_and_restart(&Shell::Here, &options, &mut report).unwrap_err();
        assert!(error.contains("does not start"), "{error}");
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "#!/bin/sh\necho old\n");
    }

    #[test]
    fn a_copy_keeps_a_server_only_build_on_the_server() {
        let current = BuildInfo::current();
        if current.kind == "server" {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("bin/akerflux");
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        script(&executable, "exit 0");
        assert_eq!(copy_source(None, &executable).unwrap(), executable, "a new install copies this build");
        assert_eq!(copy_source(Some("desktop"), &executable).unwrap(), executable);
        let error = copy_source(Some("server"), &executable).unwrap_err();
        assert!(error.contains("server-only") && error.contains("old build stays"), "{error}");

        let twin = dir.path().join("lib/akerflux/akerflux-server");
        std::fs::create_dir_all(twin.parent().unwrap()).unwrap();
        let answer = |commit: &str| {
            let build = BuildInfo { kind: "server".into(), commit: commit.into(), ..current.clone() };
            format!("echo '{}'", serde_json::to_string(&build).unwrap())
        };
        script(&twin, &answer(&current.commit));
        assert_eq!(copy_source(Some("server"), &executable).unwrap(), twin);
        script(&twin, &answer("0123456789abcdef"));
        let error = copy_source(Some("server"), &executable).unwrap_err();
        assert!(error.contains("0123456789") && error.contains("old build stays"), "{error}");
    }

    #[test]
    fn paths_and_targets_for_a_remote_shell() {
        assert_eq!(shell_path("~/.local/bin/akerflux"), "\"$HOME\"/.local/bin/akerflux");
        assert_eq!(shell_path("/opt/a b"), "'/opt/a b'");
        assert_eq!(target_triple("Linux", "x86_64").as_deref(), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(target_triple("Linux\n", "arm64\n").as_deref(), Some("aarch64-unknown-linux-gnu"));
        assert_eq!(target_triple("FreeBSD", "x86_64"), None);
    }

    #[test]
    fn the_record_keeps_how_the_server_was_built() {
        let record = InstallRecord {
            method: Method::Source {
                repo: "https://example.invalid/akerflux.git".into(),
                dir: "~/src/akerflux".into(),
                git_ref: "main".into(),
                features: SERVER_FEATURES.into(),
            },
            program: DEFAULT_PROGRAM.into(),
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["method"], "source");
        assert_eq!(json["git_ref"], "main");
        let back: InstallRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back.method, record.method);
    }
}
