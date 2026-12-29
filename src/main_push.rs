//! Local origin/main history and receipts for attributed pushes.

use crate::git_diff;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::time::SystemTime;

pub(crate) const REF: &str = "refs/heads/main";
const TRACKING: &str = "refs/remotes/origin/main";
const MAX_COMMITS: usize = 100;
const CURSOR_TAIL: usize = 4;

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

pub(crate) fn verify_receipt(workspace: &Path, receipt: &Receipt) -> Result<Receipt, String> {
    if !oid(&receipt.after) || receipt.before.as_deref().is_some_and(|before| !oid(before)) {
        return Err("The push receipt must contain commit hashes.".into());
    }
    let after = resolve(workspace, &format!("{}^{{commit}}", receipt.after))?;
    if !ancestor(workspace, &after, TRACKING) {
        return Err("The pushed commit is unavailable on the local origin/main ref.".into());
    }
    let before = receipt.before.as_ref().map(|before| resolve(workspace, &format!("{before}^{{commit}}"))).transpose()?;
    if before.as_deref().is_some_and(|before| before == after || !ancestor(workspace, before, &after)) {
        return Err("The receipt must describe a fast-forward push.".into());
    }
    Ok(Receipt { before, after })
}

fn ancestor(workspace: &Path, older: &str, newer: &str) -> bool {
    git_diff::command(workspace).args(["merge-base", "--is-ancestor", older, newer])
        .output().is_ok_and(|output| output.status.success())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Cursor {
    pub tip: Option<String>,
    count: usize,
    oldest: Option<String>,
    tail: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Event {
    stamp: String,
    row: usize,
    pub push: bool,
}

struct Entry {
    tip: String,
    stamp: String,
    push: bool,
}

pub(crate) struct Snapshot {
    tip: Option<String>,
    history: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Movement {
    pub before: Option<String>,
    pub after: Option<String>,
    pub event: Option<Event>,
    pub lines: Vec<String>,
}

impl Snapshot {
    pub(crate) fn read(workspace: &Path) -> Result<Self, String> {
        let tip = tracking_tip(workspace)?;
        let history = if tip.is_some() { read_reflog(workspace)? } else { Vec::new() };
        if tracking_tip(workspace)? != tip {
            return Err("origin/main changed while reading its history.".into());
        }
        Ok(Self { tip, history })
    }

    pub(crate) fn cursor(&self) -> Cursor {
        let start = self.history.len().saturating_sub(CURSOR_TAIL);
        Cursor {
            tip: self.tip.clone(),
            count: self.history.len(),
            oldest: self.history.first().map(|row| row.stamp.clone()),
            tail: self.history[start..].iter().map(|row| row.stamp.clone()).collect(),
        }
    }

    pub(crate) fn confirms_push(&self, after: &str) -> Option<Event> {
        self.history.iter().enumerate().rfind(|(_, entry)| entry.push && entry.tip == after)
            .map(|(row, entry)| Event { stamp: entry.stamp.clone(), row, push: true })
    }

    pub(crate) fn movements(&self, workspace: &Path, previous: &Cursor) -> Vec<Movement> {
        let mut before = previous.tip.clone();
        let mut movements = Vec::new();
        if let Some(start) = self.start(previous) {
            for (row, entry) in self.history.iter().enumerate().skip(start) {
                let after = Some(entry.tip.clone());
                if before != after {
                    let event = Some(Event { stamp: entry.stamp.clone(), row, push: entry.push });
                    movements.push(Movement::new(workspace, before, after.clone(), event));
                    before = after;
                }
            }
        }
        if before != self.tip {
            movements.push(Movement::new(workspace, before, self.tip.clone(), None));
        }
        movements
    }

    fn start(&self, previous: &Cursor) -> Option<usize> {
        if previous.count == 0 {
            return Some(0);
        }
        let len = previous.tail.len();
        let matches = |rows: &[Entry], stamps: &[String]| {
            rows.iter().map(|entry| &entry.stamp).eq(stamps)
        };
        // An appended reflog keeps its original indexes, even when the same
        // sequence of moves happens again within one second.
        if self.history.first().map(|row| &row.stamp) == previous.oldest.as_ref()
            && previous.count.checked_sub(len).and_then(|start| self.history.get(start..previous.count))
                .is_some_and(|rows| matches(rows, &previous.tail))
        {
            return Some(previous.count);
        }
        // Expiration and rotation can discard older rows. Resume after the
        // newest retained overlap, or report only the observed endpoint move.
        for overlap in (1..=len).rev() {
            if let Some(start) = self.history.windows(overlap).rposition(|rows| matches(rows, &previous.tail[len - overlap..])) {
                return Some(start + overlap);
            }
        }
        None
    }
}

impl Movement {
    pub(crate) fn new(workspace: &Path, before: Option<String>, after: Option<String>, event: Option<Event>) -> Self {
        let lines = describe(workspace, before.as_deref(), after.as_deref());
        Self { before, after, event, lines }
    }
}

fn tracking_tip(workspace: &Path) -> Result<Option<String>, String> {
    let output = git_diff::command(workspace).args(["rev-parse", "--verify", "--quiet", TRACKING])
        .output().map_err(|error| error.to_string())?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    let hash = String::from_utf8_lossy(&output.stdout);
    let hash = hash.trim();
    if output.status.success() && oid(hash) {
        Ok(Some(hash.into()))
    } else {
        Err("Git could not read origin/main.".into())
    }
}

fn git_args(workspace: &Path) -> Vec<OsString> {
    vec![OsString::from("-C"), workspace.into()]
}

pub(crate) fn describe(workspace: &Path, before: Option<&str>, after: Option<&str>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(after) = after {
        lines.extend(commit_lines(workspace, before, after, ""));
    }
    if let Some(before) = before
        && after.is_none_or(|after| !ancestor(workspace, before, after))
    {
        lines.extend(commit_lines(workspace, after, before, "Removed "));
    }
    lines
}

fn commit_lines(workspace: &Path, exclude: Option<&str>, tip: &str, prefix: &str) -> Vec<String> {
    let mut args = git_args(workspace);
    let count = (MAX_COMMITS + 1).to_string();
    args.extend(["log", "--no-show-signature", "--no-decorate", "--no-notes", "--no-color",
        "--format=%h %s", "-n", &count, tip].map(OsString::from));
    if let Some(exclude) = exclude {
        args.push(format!("^{exclude}").into());
    }
    args.push("--".into());
    let Ok((output, clipped)) = git_diff::run_bounded(&args, 256 * 1024) else {
        return vec!["  Commit details are unavailable in this repository.".into()];
    };
    let text = String::from_utf8_lossy(&output);
    let mut lines = text.lines().take(MAX_COMMITS).map(|line| {
        let line = line.chars().filter(|ch| !ch.is_control()).take(200).collect::<String>();
        format!("  {prefix}{line}")
    }).collect::<Vec<_>>();
    lines.reverse();
    if clipped || text.lines().count() > MAX_COMMITS {
        lines.insert(0, "  More commits are in the range.".into());
    }
    lines
}

fn read_reflog(workspace: &Path) -> Result<Vec<Entry>, String> {
    let mut child = git_diff::command(workspace)
        .args(["reflog", "show", "-z", "--date=raw", "--format=%H%x00%gD%x00%gs", TRACKING, "--"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|error| error.to_string())?;
    let stdout = child.stdout.take().expect("piped Git output");
    let result = parse_reflog(BufReader::new(stdout));
    let status = child.wait().map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("Git could not read the origin/main reflog.".into());
    }
    result.map_err(|error| error.to_string())
}

fn parse_reflog(mut input: impl BufRead) -> io::Result<Vec<Entry>> {
    let mut history = Vec::new();
    let mut fields = [Vec::new(), Vec::new(), Vec::new()];
    'rows: loop {
        for field in &mut fields {
            field.clear();
            input.read_until(0, field)?;
            if field.pop() != Some(0) {
                break 'rows;
            }
        }
        let [hash, selector, action] = &fields;
        let Ok(hash) = std::str::from_utf8(hash) else { continue };
        if !oid(hash) {
            continue;
        }
        let mut stamp = Sha256::new();
        stamp.update(hash.as_bytes());
        stamp.update([0]);
        stamp.update(selector);
        stamp.update([0]);
        stamp.update(action);
        history.push(Entry { tip: hash.into(), stamp: format!("{:x}", stamp.finalize()), push: action == b"update by push" });
    }
    history.reverse();
    Ok(history)
}

/// The ordinary files backend exposes the reflog and refs as local files.
/// Other backends are read through Git on every scheduled check.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
    log: FileVersion,
    loose: Option<FileVersion>,
    packed: Option<FileVersion>,
}

#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    modified: SystemTime,
    size: u64,
    #[cfg(unix)]
    inode: u64,
}

pub(crate) fn file_stamp(repository: &Path) -> Option<FileStamp> {
    let log = file_version(&repository.join("logs").join(TRACKING)).ok()??;
    let loose = file_version(&repository.join(TRACKING)).ok()?;
    let packed = file_version(&repository.join("packed-refs")).ok()?;
    (loose.is_some() || packed.is_some()).then_some(FileStamp { log, loose, packed })
}

fn file_version(path: &Path) -> io::Result<Option<FileVersion>> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    match path.metadata() {
        Ok(metadata) if metadata.is_file() => Ok(Some(FileVersion {
            modified: metadata.modified()?,
            size: metadata.len(),
            #[cfg(unix)]
            inode: metadata.ino(),
        })),
        Ok(_) => Err(io::Error::other("not a Git reference file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appended_reflog_keeps_repeated_moves_with_the_same_stamp() {
        let history = |tips: &[&str]| Snapshot {
            tip: tips.last().map(|tip| (*tip).to_owned()),
            history: tips.iter().map(|tip| Entry { tip: (*tip).into(), stamp: (*tip).into(), push: true }).collect(),
        };
        let original = history(&["aaaa", "bbbb", "aaaa"]);
        let cursor = original.cursor();
        let repeated = history(&["aaaa", "bbbb", "aaaa", "bbbb", "aaaa"]);
        assert_eq!(repeated.tip, original.tip);
        assert_eq!(repeated.start(&cursor), Some(3));
    }
}
