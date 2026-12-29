//! A receipt for an attributed fast-forward to the project's origin/main.

use crate::git_diff;
use std::ffi::OsString;
use std::path::Path;

pub(crate) const REF: &str = "refs/heads/main";
const TRACKING: &str = "refs/remotes/origin/main";
const MAX_COMMITS: usize = 100;

#[derive(Clone, Debug)]
pub(crate) struct Receipt {
    pub before: Option<String>,
    pub after: String,
}

/// Git's porcelain status supplies the server's old tip, even if the local
/// tracking ref was stale at the start of the push.
pub(crate) fn receipt(output: &str, new_ref: Option<&str>) -> Option<Receipt> {
    output.lines().find_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let flag = fields.next()?;
        let (source, destination) = fields.next()?.rsplit_once(':')?;
        let summary = fields.next()?;
        if destination != REF {
            return None;
        }
        match flag {
            " " => {
                let (before, after) = summary.split_whitespace().next()?.split_once("..")?;
                (oid(before) && oid(after)).then(|| Receipt { before: Some(before.into()), after: after.into() })
            }
            "*" => {
                let after = if oid(source) { source } else { new_ref? };
                oid(after).then(|| Receipt { before: None, after: after.into() })
            }
            _ => None,
        }
    })
}

pub(crate) fn oid(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn resolve(workspace: &Path, revision: &str) -> Result<String, String> {
    let output = git_diff::command(workspace).args(["rev-parse", "--verify", "--end-of-options", revision])
        .output().map_err(|error| error.to_string())?;
    let hash = String::from_utf8_lossy(&output.stdout);
    let hash = hash.trim();
    if output.status.success() && oid(hash) {
        Ok(hash.into())
    } else {
        Err("Git could not resolve the commit.".into())
    }
}

pub(crate) fn commits(workspace: &Path, receipt: &Receipt) -> Result<(String, Vec<String>), String> {
    if !oid(&receipt.after) || receipt.before.as_deref().is_some_and(|before| !oid(before)) {
        return Err("The push receipt must contain commit hashes.".into());
    }
    let after = resolve(workspace, &format!("{}^{{commit}}", receipt.after))?;
    let ancestor = |older: &str, newer: &str| {
        git_diff::command(workspace).args(["merge-base", "--is-ancestor", older, newer])
            .status().is_ok_and(|status| status.success())
    };
    if !ancestor(&after, TRACKING) {
        return Err("The pushed commit is unavailable on the local origin/main ref.".into());
    }
    let range = match &receipt.before {
        Some(before) => {
            let before = resolve(workspace, &format!("{before}^{{commit}}"))?;
            if before == after || !ancestor(&before, &after) {
                return Err("The receipt must describe a fast-forward push.".into());
            }
            format!("{before}..{after}")
        }
        None => after.clone(),
    };
    let mut args = vec![OsString::from("-C"), workspace.into()];
    let count = (MAX_COMMITS + 1).to_string();
    args.extend(["log", "--no-show-signature", "--no-decorate", "--no-notes", "--no-color",
        "--format=%h %s", "-n", &count, &range, "--"].map(OsString::from));
    let (output, _) = git_diff::run_bounded(&args, 256 * 1024)?;
    let text = String::from_utf8_lossy(&output);
    let mut lines = text.lines().take(MAX_COMMITS).map(|line| {
        let line = line.chars().filter(|ch| !ch.is_control()).take(200).collect::<String>();
        format!("  {line}")
    }).collect::<Vec<_>>();
    lines.reverse();
    if text.lines().count() > MAX_COMMITS {
        lines.insert(0, "  Earlier commits are in the push range.".into());
    }
    Ok((after, lines))
}
