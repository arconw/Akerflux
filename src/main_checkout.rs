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
    let mut command = Launch::new(&program);
    command.args = ["--die-with-parent", "--dev-bind", "/", "/"].map(Into::into).into();
    let mut bind = |option: &str, path: &Path| {
        command.args.extend([option.into(), path.into(), path.into()]);
    };
    tops.iter().for_each(|top| bind("--ro-bind", top));
    // Later binds win. The worktree is inside a checkout if the profile is.
    bind("--bind", &common);
    bind("--bind", &own);
    command.args.push("--".into());

    let test = std::process::Command::new(&program)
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
