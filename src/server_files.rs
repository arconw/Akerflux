//! Files of the server for a window: what the server answers about its files,
//! and how a window reads them, uploads its own and copies one to open it.

use crate::desktop_sync::{Call, Calls, FileBytes, FolderListing, call_as, window_server};
use crate::git_diff::{DiffFile, DiffLine, LineKind, MAX_DIFF_BYTES};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The most that one [`Call::ReadFile`] returns.
pub const READ_CHUNK: u64 = 8 * 1024 * 1024;
/// The largest file that a window copies from its server to open it.
pub const MAX_COPY: u64 = 512 * 1024 * 1024;
/// The largest file that a window uploads to its server.
pub const MAX_UPLOAD: usize = 256 * 1024 * 1024;
/// One request carries this much of an upload; as base64 it stays well under
/// the request size that the server reads from a window.
const UPLOAD_CHUNK: usize = 8 * 1024 * 1024;
const UPLOADS: &str = "uploads";

/// A path below a workspace, as the diff menu and chat links need it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Located {
    pub path: PathBuf,
    pub dir: bool,
    /// The command that runs the file in a terminal, if it is a script.
    pub script: Option<String>,
}

/// `path` below `workspace`, if it is a file or folder there.
pub fn locate(workspace: &Path, path: &Path) -> Result<Located, String> {
    let workspace = workspace.canonicalize().map_err(|error| error.to_string())?;
    let target = workspace.join(path).canonicalize().map_err(|error| error.to_string())?;
    if target.starts_with(&workspace) && (target.is_file() || target.is_dir()) {
        Ok(Located { dir: target.is_dir(), script: script_command(&target), path: target })
    } else {
        Err("The path is unavailable in the working tree.".into())
    }
}

/// [`locate`] on the server of this window, or here.
pub fn locate_via(calls: Option<&Calls>, workspace: &Path, path: &Path) -> Result<Located, String> {
    match calls {
        Some(calls) => call_as(&**calls, Call::Locate { workspace: workspace.to_owned(), path: path.to_owned() }),
        None => locate(workspace, path),
    }
}

/// The command that runs a file in a terminal: an executable, a script for a
/// known interpreter, or one with a `#!` line.
pub fn script_command(path: &Path) -> Option<String> {
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let argument = path.to_str()?;
    let extension = path
        .extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 {
            return Some(shell_words::quote(argument).into_owned());
        }
    }
    let interpreter = match extension.as_str() {
        "sh" => "sh",
        "bash" => "bash",
        "zsh" => "zsh",
        "fish" => "fish",
        "py" | "pyw" => {
            if cfg!(windows) {
                "python"
            } else {
                "python3"
            }
        }
        "rb" => "ruby",
        "js" | "mjs" | "cjs" => "node",
        "pl" => "perl",
        "php" => "php",
        "lua" => "lua",
        "ps1" => {
            if cfg!(windows) {
                "powershell -File"
            } else {
                "pwsh -File"
            }
        }
        "exe" | "com" | "bat" | "cmd" if cfg!(windows) => return Some(format!("\"{}\"", argument.replace('%', "%%"))),
        _ => "",
    };
    if !interpreter.is_empty() {
        let argument = if cfg!(windows) {
            format!("\"{}\"", argument.replace('%', "%%"))
        } else {
            shell_words::quote(argument).into_owned()
        };
        return Some(format!("{interpreter} {argument}"));
    }
    let file = std::fs::File::open(path).ok()?;
    let mut first = String::new();
    BufReader::new(file.take(1024)).read_line(&mut first).ok()?;
    let mut parts = shell_words::split(first.strip_prefix("#!")?.trim()).ok()?;
    if parts.is_empty() {
        return None;
    }
    parts.push(argument.to_owned());
    Some(shell_words::join(parts.iter().map(String::as_str)))
}

/// The most folder names that one [`Call::Folders`] returns.
const MAX_FOLDERS: usize = 2000;

/// The folders in `path` on this machine, for a window that browses the
/// server's folders. `~` stands for the home folder here, not the window's.
pub fn list_folders(path: &Path) -> Result<FolderListing, String> {
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let wanted = match path.strip_prefix("~") {
        _ if path.as_os_str().is_empty() => home.clone(),
        Ok(rest) => home.join(rest),
        Err(_) => path.to_owned(),
    };
    let folder = wanted.canonicalize().map_err(|error| format!("{}: {error}", wanted.display()))?;
    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let entries = std::fs::read_dir(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let mut folders: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    folders.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    let more = folders.len() > MAX_FOLDERS;
    folders.truncate(MAX_FOLDERS);
    Ok(FolderListing { parent: folder.parent().map(Path::to_path_buf), path: folder, home, folders, more })
}

/// Up to `limit` bytes of a file from `offset`, and its length.
pub fn read_file(path: &Path, offset: u64, limit: u64) -> Result<FileBytes, String> {
    let mut file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let len = file.metadata().map_err(|error| error.to_string())?.len();
    file.seek(SeekFrom::Start(offset.min(len))).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(limit.min(READ_CHUNK))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(FileBytes { bytes, len })
}

/// Up to `limit` bytes before `end`, or before the end of the file.
pub fn read_tail(path: &Path, end: Option<u64>, limit: u64) -> Result<crate::desktop_sync::FileTail, String> {
    let len = std::fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?.len();
    let end = end.unwrap_or(len).min(len);
    let start = end.saturating_sub(limit.min(READ_CHUNK));
    let part = read_file(path, start, end - start)?;
    Ok(crate::desktop_sync::FileTail { bytes: part.bytes, start, len: part.len })
}

/// Part of a file of the window's server, or of this machine.
pub fn read_part(path: &Path, offset: u64, limit: u64) -> Result<FileBytes, String> {
    read_part_via(window_server().map(|server| &server.calls), path, offset, limit)
}

pub(crate) fn read_part_via(calls: Option<&Calls>, path: &Path, offset: u64, limit: u64) -> Result<FileBytes, String> {
    match calls {
        Some(calls) => call_as(&**calls, Call::ReadFile { path: path.to_owned(), offset, limit }),
        None => read_file(path, offset, limit),
    }
}

/// A whole file of the window's server, or of this machine, up to `max` bytes.
pub fn read_all(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    read_all_via(window_server().map(|server| &server.calls), path, max)
}

pub(crate) fn read_all_via(calls: Option<&Calls>, path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let Some(calls) = calls else {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(max + 1).read_to_end(&mut bytes))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if bytes.len() as u64 > max {
            return Err(format!("{} is larger than {} MB.", path.display(), max / 1024 / 1024));
        }
        return Ok(bytes);
    };
    let mut bytes = Vec::new();
    loop {
        let part = read_part_via(Some(calls), path, bytes.len() as u64, READ_CHUNK)?;
        if part.len > max || (bytes.len() + part.bytes.len()) as u64 > max {
            return Err(format!("{} is larger than {} MB.", path.display(), max / 1024 / 1024));
        }
        let done = part.bytes.is_empty();
        bytes.extend(part.bytes);
        if done || bytes.len() as u64 >= part.len {
            return Ok(bytes);
        }
    }
}

/// Files and folders of a server on another machine that the window shows,
/// such as an issue's folder or a script's log in a draft. Other paths in a
/// window are its own machine's.
static SERVER_PLACES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

pub fn note_server_place(path: &Path) {
    if window_server().is_none_or(|server| server.target.is_none()) {
        return;
    }
    let mut places = SERVER_PLACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !places.iter().any(|known| known == path) {
        places.push(path.to_owned());
    }
}

/// Whether `path` is a file of a server over SSH or in WSL.
#[must_use]
pub fn is_server_file(path: &Path) -> bool {
    window_server().is_some_and(|server| server.target.is_some())
        && SERVER_PLACES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|place| path.starts_with(place))
}

/// A file that the window shows, from its server or from this machine.
pub fn read_shown(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    if is_server_file(path) {
        return read_all(path, max);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(max + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 > max {
        return Err(format!("{} is larger than {} MB.", path.display(), max / 1024 / 1024));
    }
    Ok(bytes)
}

/// Keeps bytes from a window in the profile and returns the path.
pub fn store_upload(configuration: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.len() > MAX_UPLOAD {
        return Err(format!("A file can be up to {} MB.", MAX_UPLOAD / 1024 / 1024));
    }
    let name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .unwrap_or("file");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let folder = configuration.join(UPLOADS).join(format!("{stamp:x}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let path = folder.join(name);
    std::fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

/// Adds the next part of an upload that [`store_upload`] began.
pub fn append_upload(configuration: &Path, path: &Path, bytes: &[u8]) -> Result<u64, String> {
    use std::io::Write;
    let uploads = std::fs::canonicalize(configuration.join(UPLOADS)).map_err(|error| error.to_string())?;
    let file = std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !file.starts_with(&uploads) || !file.is_file() {
        return Err(format!("{} is not an upload of this server.", path.display()));
    }
    let len = file.metadata().map_err(|error| error.to_string())?.len() + bytes.len() as u64;
    if len > MAX_UPLOAD as u64 {
        return Err(format!("A file can be up to {} MB.", MAX_UPLOAD / 1024 / 1024));
    }
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .and_then(|mut open| open.write_all(bytes))
        .map_err(|error| format!("{}: {error}", file.display()))?;
    Ok(len)
}

/// A file of this machine as the window's server can open it: the same path
/// on this machine, or a copy that the server keeps.
pub fn upload_path(calls: &Calls, path: &Path) -> Result<PathBuf, String> {
    if is_server_file(path) {
        return Ok(path.to_owned());
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("file").to_owned();
    upload(calls, &name, bytes)
}

pub fn upload(calls: &Calls, name: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    if bytes.len() > MAX_UPLOAD {
        return Err(format!("{name} is larger than {} MB.", MAX_UPLOAD / 1024 / 1024));
    }
    let mut parts = bytes.chunks(UPLOAD_CHUNK);
    let first = parts.next().unwrap_or_default().to_vec();
    let path: PathBuf = call_as(&**calls, Call::Upload { name: name.to_owned(), bytes: first })?;
    for part in parts {
        call_as::<u64>(&**calls, Call::UploadMore { path: path.clone(), bytes: part.to_vec() })?;
    }
    Ok(path)
}

/// Whether the server is another machine, so that a desktop app gets copies.
#[must_use]
pub fn server_is_elsewhere() -> bool {
    window_server().is_some_and(|server| server.target.as_ref().is_some_and(|target| !target.wsl))
}

/// The WSL distribution of the window's server.
#[must_use]
pub fn wsl_distribution() -> Option<&'static str> {
    let target = window_server()?.target.as_ref()?;
    target.wsl.then_some(target.host.as_str())
}

/// Whether `path` is a Linux path that this window got from its server, on a
/// computer that writes paths otherwise.
fn foreign(path: &Path) -> bool {
    cfg!(windows) && path.to_str().is_some_and(|path| path.starts_with('/') && !path.starts_with("//"))
}

/// Whether the window's server is one whose paths a Windows window reads as
/// Linux paths.
#[must_use]
pub fn server_paths_are_foreign() -> bool {
    cfg!(windows) && window_server().is_some_and(|server| server.target.is_some())
}

/// Whether `path` is absolute, on this computer or on the window's server.
#[must_use]
pub fn is_absolute(path: &Path) -> bool {
    path.is_absolute() || server_paths_are_foreign() && foreign(path)
}

/// `name` below `base`, written as the machine that holds `base` writes it.
#[must_use]
pub fn join(base: &Path, name: impl AsRef<Path>) -> PathBuf {
    let name = name.as_ref();
    match (base.to_str(), name.to_str()) {
        (Some(folder), Some(name)) if foreign(base) && !foreign(Path::new(name)) => {
            format!("{}/{}", folder.trim_end_matches('/'), name.replace('\\', "/")).into()
        }
        _ => base.join(name),
    }
}

/// The name of a copy for a desktop app, whose title bar then says what it is.
/// Of the server's name it keeps letters, digits and harmless punctuation.
#[must_use]
pub fn copy_name(path: &Path, extension: &str) -> String {
    let plain = |text: &str, limit: usize| {
        let mut plain = String::new();
        for letter in text.chars() {
            // Combining accents are not letters, but parts of them.
            let letter = if letter.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&letter)
                || " -_.()[]+".contains(letter) { letter } else { '_' };
            if plain.len() + letter.len_utf8() > limit {
                break;
            }
            plain.push(letter);
        }
        plain
    };
    let stem = plain(&path.file_stem().unwrap_or_default().to_string_lossy(), 120);
    let extension = plain(extension, 32);
    let dot = if extension.is_empty() { "" } else { "." };
    format!("Copy of {stem}{dot}{extension}").trim_end_matches([' ', '.']).to_owned()
}

/// The path by which this computer opens a file of the window's server where
/// it is: a server of this computer, or a WSL distribution.
#[must_use]
pub fn opened_in_place(path: &Path) -> Option<PathBuf> {
    match wsl_distribution() {
        Some(distro) => crate::wsl::windows_path(distro, path),
        None => (!server_is_elsewhere()).then(|| path.to_owned()),
    }
}

/// A file of the server as this machine can open it: the file itself where
/// that works, else a copy in the cache.
pub fn local_copy(path: &Path) -> Result<PathBuf, String> {
    if let Some(path) = opened_in_place(path) {
        return Ok(path);
    }
    let bytes = read_all(path, MAX_COPY)?;
    let folder = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let cache = folder("XDG_CACHE_HOME")
        .or_else(|| if cfg!(windows) { folder("LOCALAPPDATA") } else { None })
        .or_else(|| folder("HOME").map(|home| home.join(".cache")))
        .ok_or("There is no cache folder for a copy of the file.")?;
    // A name of the server may not be a name of this computer.
    let plain = |name: &std::ffi::OsStr| {
        let name = name.to_string_lossy();
        if cfg!(windows) { name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_") } else { name.replace(['/', '\\'], "_") }
    };
    let label = window_server().map_or_else(String::new, |server| plain(server.label.as_ref()));
    let mut copy = cache.join("akerflux").join("server-files").join(label);
    for part in path.parent().unwrap_or(path).components() {
        if let std::path::Component::Normal(part) = part {
            copy.push(plain(part));
        }
    }
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    copy.push(copy_name(path, &extension));
    if let Some(parent) = copy.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(&copy, bytes).map_err(|error| format!("{}: {error}", copy.display()))?;
    Ok(copy)
}

/// Opens a terminal of this computer in `folder` of the window's server and
/// runs `command` there.
pub fn open_terminal(folder: &Path, command: Option<&str>) -> Result<(), String> {
    open_terminal_of(window_server().and_then(|server| server.target.as_ref()), folder, "", command)
}

/// [`open_terminal`] for a given server, or for this computer. On a server,
/// `setup` runs first: the line that sets the values of a script's fields.
pub fn open_terminal_of(
    target: Option<&crate::link::ServerTarget>,
    folder: &Path,
    setup: &str,
    command: Option<&str>,
) -> Result<(), String> {
    let Some(target) = target else {
        return crate::system_terminal::open(folder, command);
    };
    let folder = shell_words::quote(&folder.display().to_string()).into_owned();
    let setup = if setup.is_empty() { String::new() } else { format!("{setup}\n") };
    let script = match command {
        Some(command) => format!("{setup}cd {folder} && {command}; exec \"${{SHELL:-/bin/sh}}\" -l"),
        None => format!("cd {folder} && exec \"${{SHELL:-/bin/sh}}\" -l"),
    };
    crate::system_terminal::run_program(&target.terminal_words(&script))
}

/// What a file link in a chat points to.
pub struct LinkedFile {
    pub path: String,
    pub source: Result<DiffFile, String>,
    pub image: Option<image::RgbaImage>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LinkedFileWire {
    path: String,
    source: Result<DiffFile, String>,
    image: Option<FileBytes>,
}

/// [`linked_file`] on the server of this window, or here.
pub fn linked_file_via(
    calls: Option<&Calls>,
    workspace: &Path,
    git_root: Option<&Path>,
    path: &Path,
    line: Option<usize>,
) -> Result<LinkedFile, String> {
    let Some(calls) = calls else {
        return linked_file(workspace, git_root, path, line);
    };
    let call = Call::FileLink {
        workspace: workspace.to_owned(),
        git_root: git_root.map(Path::to_path_buf),
        path: path.to_owned(),
        line,
    };
    let wire: LinkedFileWire = call_as(&**calls, call)?;
    let image = wire
        .image
        .map(|file| crate::git_panel::decode_preview(&file.bytes))
        .transpose()?;
    Ok(LinkedFile { path: wire.path, source: wire.source, image })
}

pub(crate) fn linked_file_wire(
    workspace: &Path,
    git_root: Option<&Path>,
    path: &Path,
    line: Option<usize>,
) -> Result<LinkedFileWire, String> {
    let linked = linked_file(workspace, git_root, path, line)?;
    Ok(LinkedFileWire {
        path: linked.path,
        source: linked.source,
        image: linked.image.map(crate::git_panel::png).transpose()?,
    })
}

/// The excerpt around `line` of a file in `workspace`, or its picture.
pub fn linked_file(
    workspace: &Path,
    git_root: Option<&Path>,
    path: &Path,
    line: Option<usize>,
) -> Result<LinkedFile, String> {
    let workspace = workspace.canonicalize().map_err(|error| error.to_string())?;
    let path = path.canonicalize().map_err(|error| format!("Could not find the file. {error}"))?;
    if !path.starts_with(&workspace) || !path.is_file() {
        return Err("The link must point to a file in this chat’s workspace.".into());
    }
    let relative = git_root
        .and_then(|root| path.strip_prefix(root).ok())
        .or_else(|| path.strip_prefix(&workspace).ok())
        .expect("the file is inside the workspace");
    let label = relative.to_string_lossy().to_string();
    if line.is_none() && crate::git_panel::is_preview_image(&label) {
        let image = crate::git_panel::read_image_preview(&path)?;
        return Ok(LinkedFile { path: label, source: Err("Image preview".into()), image: Some(image) });
    }
    let source = source_excerpt(&path, &label, line.unwrap_or(1));
    Ok(LinkedFile { path: label, source, image: None })
}

fn source_excerpt(path: &Path, label: &str, line: usize) -> Result<DiffFile, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("Could not open the file. {error}"))?;
    let mut reader = BufReader::new(file);
    let start = line.saturating_sub(20).max(1);
    for _ in 1..start {
        if reader.skip_until(b'\n').map_err(|error| error.to_string())? == 0 {
            return Err("The file does not reach that line.".into());
        }
    }
    let lines = reader
        .take(MAX_DIFF_BYTES as u64)
        .lines()
        .take(41)
        .enumerate()
        .map(|(index, text)| {
            Ok(DiffLine {
                kind: LineKind::Context,
                old_no: None,
                new_no: u32::try_from(start + index).ok(),
                text: text.map_err(|error| format!("Could not preview the file as text. {error}"))?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if line > 1 && line.saturating_sub(start) >= lines.len() {
        return Err("The file does not reach that line.".into());
    }
    if lines.iter().any(|line| line.text.contains('\0')) {
        return Err("This file cannot be previewed as text.".into());
    }
    let body = lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
    Ok(DiffFile { path: label.into(), added: 0, removed: 0, lines, body, binary: false, truncated: false })
}

#[cfg(test)]
mod tests {
    use super::{copy_name, list_folders};
    use std::path::Path;

    #[test]
    fn a_copy_is_named_as_one_and_keeps_nothing_harmful_of_the_name() {
        let name = |path: &str, extension: &str| copy_name(Path::new(path), extension);
        assert_eq!(name("/work/My notes (1).MD", "md"), "Copy of My notes (1).md");
        assert_eq!(name("/work/отчёт v1.2.txt", "txt"), "Copy of отчёт v1.2.txt");
        assert_eq!(name("/work/a,b\n\"c\"|\u{202e}d.md", "md"), "Copy of a_b__c___d.md");
        assert_eq!(name("/work/.env", ""), "Copy of .env");
        assert_eq!(name("/work/name. ", ""), "Copy of name");
        let long = name(&format!("/work/{}.log", "я".repeat(200)), "log");
        assert!(long.len() < 200 && long.ends_with("я.log"), "{long}");
    }

    #[test]
    fn a_folder_lists_its_visible_folders_in_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["beta", "Alpha", ".hidden"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("file.txt"), "").unwrap();
        let listing = list_folders(dir.path()).unwrap();
        let folder = dir.path().canonicalize().unwrap();
        assert_eq!(listing.folders, ["Alpha", "beta"]);
        assert_eq!(listing.parent.as_deref(), folder.parent());
        assert_eq!(listing.path, folder);
        assert!(!listing.more);
        assert!(list_folders(&dir.path().join("file.txt")).unwrap_err().contains("is not a folder"));
        assert!(list_folders(&dir.path().join("missing")).is_err());
    }
}
