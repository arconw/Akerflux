//! Keeps the main checkout read-only for an agent that works in a worktree.
//!
//! The agent and everything it starts run in a mount namespace where the files
//! of the main checkout cannot be changed. The Git data stays writable, because
//! a commit in a worktree goes there. This stops mistakes. It is no wall against
//! an agent that asks a service outside of the namespace to write for it.

use crate::acp::Launch;
use crate::aliases::repository;
use std::path::{Path, PathBuf};

const HELP: &str = "or let the user turn the protection off in the project settings, Worktrees";

/// The checkout of the project, and the first one of its repository when the
/// project is a worktree itself.
fn checkouts(project: &Path) -> Option<(Vec<PathBuf>, PathBuf)> {
    let (top, common) = repository(project)?;
    let mut tops = vec![top.canonicalize().ok()?];
    if common.file_name().is_some_and(|name| name == ".git")
        && let Some(first) = common.parent()
        && !tops.contains(&first.to_owned())
    {
        tops.push(first.to_owned());
    }
    Some((tops, common))
}

fn bubblewrap() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .chain([PathBuf::from("/usr/bin")])
        .map(|folder| folder.join("bwrap"))
        .find(|file| file.is_file())
}

/// OpenSSH checks the owner of its included files. An unprivileged user
/// namespace cannot represent host root, so give SSH read-only copies of its
/// client configuration with an owner that is mapped there.
fn with_ssh_config(program: &Path) -> Launch {
    let drop_ins = std::fs::read_dir("/etc/ssh/ssh_config.d")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "conf"));
    let fixed = [
        PathBuf::from("/etc/ssh/ssh_config"),
        PathBuf::from("/etc/crypto-policies/back-ends/openssh.config"),
    ];
    let paths = drop_ins
        .chain(fixed)
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| path.is_file())
        .collect::<std::collections::BTreeSet<_>>();
    if paths.is_empty() || !Path::new("/bin/bash").is_file() {
        return Launch::new(program).args(["--die-with-parent", "--dev-bind", "/", "/"]);
    }

    // Open each file before checking its metadata, then hand that same
    // descriptor to bubblewrap. It snapshots the bytes before starting ACP.
    // The paths are canonical because bubblewrap cannot mount on a symlink.
    const COPY: &str = r#"
program=$1; shift
mounts=()
while [[ $1 != -- ]]; do
    path=$1; shift
    if ! { exec {fd}< "$path"; } 2>/dev/null; then continue; fi
    if [[ -f /proc/self/fd/$fd ]] &&
       read -r owner mode < <(/usr/bin/stat -Lc '%u %a' "/proc/self/fd/$fd") &&
       [[ $owner == 0 ]] && (( (8#$mode & 022) == 0 )); then
        mounts+=(--ro-bind-data "$fd" "$path")
    else
        exec {fd}<&-
    fi
done
shift
exec "$program" --die-with-parent --dev-bind / / "${mounts[@]}" "$@"
"#;
    Launch::new("/bin/bash")
        .args(["-p", "-c", COPY, "akerflux-ssh-config"])
        .arg(program)
        .args(paths)
        .arg("--")
}

/// Changes how an agent is started. `Err` when it cannot be enforced: then the
/// agent must not start at all.
pub fn protect(launch: Launch, project: &Path, worktree: &Path) -> Result<Launch, String> {
    if !cfg!(target_os = "linux") {
        return Err(format!(
            "The main checkout has to stay read-only for this agent, and that works on Linux only. Work without a worktree, {HELP}."
        ));
    }
    let program = bubblewrap().ok_or_else(|| {
        format!(
            "The main checkout has to stay read-only for this agent, and that needs bubblewrap (bwrap). Install it, {HELP}."
        )
    })?;
    let (tops, common) =
        checkouts(project).ok_or("The Git repository of this project is not available.")?;
    let (own, _) = repository(worktree).ok_or("The worktree is not available.")?;
    let home = std::env::var_os("HOME").map(PathBuf::from).and_then(|home| home.canonicalize().ok());
    if let Some(home) = home
        && tops.iter().any(|top| home.starts_with(top))
    {
        return Err(format!(
            "The main checkout contains the home folder, where the agent keeps its own files, so it cannot be read-only. Work without a worktree, {HELP}."
        ));
    }
    let mut command = with_ssh_config(&program);
    let mut bind = |option: &str, path: &Path| {
        command.args.extend([option.into(), path.into(), path.into()]);
    };
    tops.iter().for_each(|top| bind("--ro-bind", top));
    // Later binds win. The worktree is inside a checkout if the profile is.
    bind("--bind", &common);
    bind("--bind", &own);
    command.args.push("--".into());

    let test = std::process::Command::new(&command.command)
        .args(&command.args)
        .arg("true")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if !test.status.success() {
        return Err(format!(
            "The main checkout has to stay read-only for this agent, but bubblewrap does not work here: {}. Allow it in the system, {HELP}.",
            String::from_utf8_lossy(&test.stderr).trim()
        ));
    }
    command.args.push(launch.command.into());
    command.args.extend(launch.args);
    Ok(Launch { env: launch.env, cwd: launch.cwd, ..command })
}
