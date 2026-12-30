//! Markdown deliveries in agent replies. Only thumbnails load with the transcript.
//! All paths belong to the server. A desktop app gets a text document or picture
//! itself when the server runs on this machine or in WSL, and else a private
//! copy, which the preview and the name of the file call one.

use super::git_panel::{Job, job, poll};
use super::{AgentFile, AppWindow, ViewState, diff_actions, screenshots};
use crate::domain::ThreadId;
use crate::{desktop_sync, git_panel, server_files};
use slint::{Image, Model, ModelRc, VecModel};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Auto,
    Preview,
    Diff,
    Reveal,
}

#[derive(Debug, PartialEq, Eq)]
struct Link {
    path: PathBuf,
    line: Option<usize>,
    mode: Mode,
}

fn parse(destination: &str) -> Option<Link> {
    let (mode, raw) = [
        ("akerflux-file:", Mode::Preview),
        ("akerflux-diff:", Mode::Diff),
        (crate::markdown::SHOW_IN_FOLDER, Mode::Reveal),
    ]
    .into_iter()
    .find_map(|(prefix, mode)| Some((mode, destination.strip_prefix(prefix)?)))
    .unwrap_or((Mode::Auto, destination));
    let (path, line) = parse_file_link(raw)?;
    let name = path.to_str()?;
    if name.chars().any(char::is_control) || name.starts_with("//") || name.starts_with(r"\\") {
        return None;
    }
    let mode = match mode {
        Mode::Auto if line.is_none() && git_panel::is_preview_image(name) => Mode::Preview,
        Mode::Preview | Mode::Reveal if line.is_some() => return None,
        mode => mode,
    };
    Some(Link { path, line, mode })
}

/// A path of a Linux server, as a window on another system reads it from a link.
fn foreign_path(path: &str) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    let mut rest = path.as_bytes();
    while let [byte, tail @ ..] = rest {
        let escaped = (*byte == b'%').then(|| tail.get(..2)).flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(escaped.unwrap_or(*byte));
        rest = if escaped.is_some() { &tail[2..] } else { tail };
    }
    let path = String::from_utf8(bytes).ok()?;
    (path.starts_with('/') && !path.starts_with("//")).then(|| path.into())
}

fn parse_file_link(destination: &str) -> Option<(PathBuf, Option<usize>)> {
    // Antigravity writes `file:///path#L10` or `#L10-L12`.
    if destination.starts_with("file:///") {
        let url = url::Url::parse(destination).ok()?;
        let line = url.fragment().and_then(|fragment| {
            fragment.strip_prefix('L')?.split('-').next()?.parse().ok()
        });
        let path = if server_files::server_paths_are_foreign() {
            foreign_path(url.path())?
        } else {
            url.to_file_path().ok()?
        };
        return Some((path, line.filter(|line| *line > 0)));
    }
    let (path, line) = destination
        .rsplit_once(':')
        .and_then(|(path, line)| Some((path, Some(line.parse::<usize>().ok()?))))
        .unwrap_or((destination, None));
    if path.starts_with("//") || !server_files::is_absolute(Path::new(path)) || line == Some(0) {
        return None;
    }
    if server_files::server_paths_are_foreign() && path.starts_with('/') {
        return Some((foreign_path(path)?, line));
    }
    let path = path.replace('#', "%23").replace('?', "%3F");
    let slash = if path.starts_with('/') { "" } else { "/" };
    let url = url::Url::parse(&format!("file://{slash}{path}")).ok()?;
    Some((url.to_file_path().ok()?, line))
}

pub(super) fn cards(links: Vec<String>) -> ModelRc<AgentFile> {
    let mut seen = HashSet::new();
    let files = links.into_iter().filter_map(|destination| {
        let link = parse(&destination)?;
        if link.mode != Mode::Preview || !seen.insert(link.path.clone()) {
            return None;
        }
        Some(AgentFile {
            name: link.path.file_name()?.to_str()?.into(),
            destination: destination.into(),
            needs_thumbnail: git_panel::is_preview_image(link.path.to_str()?),
            thumbnail: Image::default(),
        })
    }).collect::<Vec<_>>();
    ModelRc::new(VecModel::from(files))
}

struct Thumbnail {
    files: ModelRc<AgentFile>,
    index: usize,
    job: Job<image::DynamicImage>,
}

struct Preview {
    workspace: (ThreadId, PathBuf),
    path: PathBuf,
    job: Option<Job<Content>>,
    opens: Opens,
}

/// What the preview's button gives a desktop app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Opens {
    #[default]
    Nothing,
    Original,
    /// A copy of a file of this machine.
    LocalCopy,
    /// A copy of a file of a server elsewhere.
    ServerCopy,
}

impl Opens {
    /// What the preview says on top of a file that opens as a copy.
    fn note(self) -> &'static str {
        match self {
            Self::LocalCopy => "Copy: edits to it do not reach the original file.",
            Self::ServerCopy => "Copy: edits to it do not reach the server.",
            Self::Nothing | Self::Original => "",
        }
    }
}

/// A file for a desktop app in a folder of its own, removed with it.
struct AppCopy {
    file: PathBuf,
    _folder: tempfile::TempDir,
}

/// Where the files of the window's server are for this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Files<'a> {
    Here,
    /// In a distribution of this computer, which Windows reads by its own path.
    Wsl(&'a str),
    Elsewhere,
}

impl Files<'_> {
    fn of_window() -> Files<'static> {
        match server_files::wsl_distribution() {
            Some(distro) => Files::Wsl(distro),
            None if server_files::server_is_elsewhere() => Files::Elsewhere,
            None => Files::Here,
        }
    }

    /// The path of an original as the desktop opener of this computer reads
    /// it; `None` when a desktop app gets a copy.
    fn original(self, path: &Path) -> Option<PathBuf> {
        match self {
            Self::Elsewhere => None,
            Self::Wsl(distro) => crate::wsl::windows_path(distro, path),
            Self::Here if cfg!(windows) => path.to_str().and_then(windows_path).map(PathBuf::from),
            Self::Here => Some(path.to_owned()),
        }
    }
}

enum Content {
    Picture(image::DynamicImage, Opens),
    Document(String, Opens),
    Copy(AppCopy),
    /// A text document or picture that this computer can open where it is.
    Original(PathBuf),
}

#[derive(Default)]
pub(super) struct State {
    thumbnail: Option<Thumbnail>,
    preview: Option<Preview>,
    // Desktop openers return before the receiving app reads the file.
    copies: Vec<AppCopy>,
}

/// False only for browser links. Never pass an unrecognized file or scheme
/// to the platform's URL handler.
pub(super) fn open(ui: &AppWindow, view: &mut ViewState, destination: &str) -> bool {
    let Some(link) = parse(destination) else {
        return !url::Url::parse(destination)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http" | "mailto"));
    };
    let Some(workspace) = view.workspace.clone() else { return true };
    if link.mode != Mode::Preview {
        let mut failure = None;
        if link.mode != Mode::Diff && link.line.is_none() {
            let opened = diff_actions::open_link(&workspace.1, &link.path, link.mode == Mode::Reveal, |path| {
                let Content::Copy(copy) = load(&workspace.1, path, true)? else { unreachable!() };
                diff_actions::desktop_open(&copy.file)?;
                view.agent_files.copies.push(copy);
                Ok(())
            });
            match opened {
                Some(Ok(())) => return true,
                Some(Err(error)) => failure = Some(error),
                None => {}
            }
        }
        view.git.open_file_link(ui, link.path, link.line, failure);
        return true;
    }
    let folder = workspace.1.clone();
    let path = link.path;
    let requested = path.clone();
    let job = job("agent-preview", move || load(&folder, &requested, false));
    ui.set_attachment_preview_title(path.file_name().unwrap_or_default().to_string_lossy().as_ref().into());
    ui.set_attachment_preview_detail(path.display().to_string().into());
    show_text(ui, "Loading file…", Opens::Nothing);
    view.agent_files.preview = Some(Preview { workspace, path, job: Some(job), opens: Opens::Nothing });
    ui.set_attachment_preview_open(true);
    true
}

pub(super) fn close(ui: &AppWindow, view: &mut ViewState) {
    view.agent_files.preview = None;
    ui.set_attachment_preview_can_open(false);
    ui.set_attachment_preview_open(false);
}

pub(super) fn external(ui: &AppWindow, view: &mut ViewState) {
    let Some(preview) = &mut view.agent_files.preview else { return };
    if !ui.get_attachment_preview_open() || !ui.get_attachment_preview_can_open()
        || view.workspace.as_ref() != Some(&preview.workspace) || preview.job.is_some()
    {
        return;
    }
    let folder = preview.workspace.1.clone();
    let path = preview.path.clone();
    show_text(ui, "Opening file…", Opens::Nothing);
    preview.job = Some(job("agent-copy", move || load(&folder, &path, true)));
}

fn show_text(ui: &AppWindow, text: &str, opens: Opens) {
    ui.set_attachment_preview_image(Image::default());
    ui.set_attachment_preview_kind("text".into());
    ui.set_attachment_preview_text(text.into());
    show_button(ui, opens);
}

fn show_button(ui: &AppWindow, opens: Opens) {
    ui.set_attachment_preview_can_open(opens != Opens::Nothing);
    ui.set_attachment_preview_copy_note(opens.note().into());
}

pub(super) fn sync(ui: &AppWindow, view: &mut ViewState) {
    if let Some(preview) = &mut view.agent_files.preview {
        if view.workspace.as_ref() != Some(&preview.workspace) || !ui.get_attachment_preview_open() {
            close(ui, view);
        } else if let Some(result) = preview.job.as_ref().and_then(poll) {
            preview.job = None;
            // Checked here, right before the app gets the file itself. The
            // server of a WSL distribution has just checked its own.
            let files = Files::of_window();
            let result = result.and_then(|content| match content {
                Content::Original(path) if files == Files::Here => {
                    check_original(&path).map(|()| Content::Original(path))
                }
                content => Ok(content),
            });
            match result {
                Ok(Content::Picture(image, opens)) => {
                    preview.opens = opens;
                    ui.set_attachment_preview_kind("image".into());
                    ui.set_attachment_preview_text("".into());
                    ui.set_attachment_preview_image(screenshots::full(&image));
                    show_button(ui, opens);
                }
                Ok(Content::Document(text, opens)) => {
                    preview.opens = opens;
                    show_text(ui, &text, opens);
                }
                Ok(Content::Copy(copy)) => match diff_actions::desktop_open(&copy.file) {
                    Ok(()) => {
                        view.agent_files.copies.push(copy);
                        close(ui, view);
                    }
                    Err(error) => show_text(ui, &error, preview.opens),
                },
                Ok(Content::Original(path)) => match files.original(&path).ok_or_else(|| REFUSED.to_owned())
                    .and_then(|path| diff_actions::desktop_open(&path)) {
                    Ok(()) => close(ui, view),
                    Err(error) => show_text(ui, &error, preview.opens),
                },
                Err(error) => show_text(ui, &error, Opens::Nothing),
            }
        }
    }

    // Work on one visible picture at a time. A measured offscreen row or a
    // file card must never cause a document download.
    if let Some(pending) = &view.agent_files.thumbnail {
        let Some(result) = poll(&pending.job) else { return };
        if let Some(mut file) = pending.files.row_data(pending.index) {
            if let Ok(image) = result {
                file.thumbnail = screenshots::thumbnail(&image);
            }
            file.needs_thumbnail = false;
            pending.files.set_row_data(pending.index, file);
        }
        view.agent_files.thumbnail = None;
    }
    let Some((_, workspace)) = &view.workspace else { return };
    for item in view.transcript.visible.iter() {
        let Some((index, file)) = item.files.iter().enumerate().find(|(_, file)| file.needs_thumbnail) else {
            continue;
        };
        let Some(link) = parse(&file.destination) else { continue };
        let folder = workspace.clone();
        let job = job("agent-thumbnail", move || {
            let calls = desktop_sync::window_calls();
            let linked = server_files::linked_file_via(calls.as_ref(), &folder, None, &link.path, None)?;
            linked.image.map(image::DynamicImage::ImageRgba8).ok_or_else(|| "No thumbnail".to_owned())
        });
        view.agent_files.thumbnail = Some(Thumbnail { files: item.files, index, job });
        break;
    }
}

fn load(workspace: &Path, path: &Path, external: bool) -> Result<Content, String> {
    load_via(desktop_sync::window_calls().as_ref(), workspace, path, external, Files::of_window())
}

fn load_via(
    calls: Option<&desktop_sync::Calls>,
    workspace: &Path,
    path: &Path,
    external: bool,
    files: Files<'_>,
) -> Result<Content, String> {
    let found = server_files::locate_via(calls, workspace, path)?;
    if found.dir {
        return Err("The link must point to a file in this chat’s workspace.".into());
    }
    let path = &found.path;
    let name = path.to_string_lossy();
    let extension = path.extension().and_then(|part| part.to_str()).unwrap_or_default().to_ascii_lowercase();
    let picture = git_panel::is_preview_image(&name);
    let text = matches!(extension.as_str(), "txt" | "md" | "log" | "csv" | "tsv" | "json");
    let document = matches!(extension.as_str(),
        "pdf" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "rtf" | "zip");
    let allowed = found.script.is_none() && (text || document || picture || git_panel::is_media_file(&name));
    let original = (text || picture) && files.original(path).is_some();
    let opens = match (allowed, original) {
        (false, _) => Opens::Nothing,
        (true, true) => Opens::Original,
        (true, false) if files != Files::Elsewhere => Opens::LocalCopy,
        (true, false) => Opens::ServerCopy,
    };
    if external {
        return match opens {
            Opens::Nothing => Err(REFUSED.into()),
            Opens::Original => {
                if matches!(files, Files::Wsl(_)) {
                    // The content is read where the file lives, not through
                    // the path that Windows opens.
                    let head = server_files::read_part_via(calls, path, 0, HEAD_BYTES)?;
                    if is_program(&head.bytes) {
                        return Err(REFUSED.into());
                    }
                }
                Ok(Content::Original(path.clone()))
            }
            Opens::LocalCopy | Opens::ServerCopy => {
                let bytes = server_files::read_all_via(calls, path, server_files::MAX_COPY)?;
                copy_for_app(path, &extension, &bytes).map(Content::Copy)
            }
        };
    }
    if picture {
        let bytes = server_files::read_all_via(calls, path, screenshots::MAX_FILE_BYTES)?;
        let image = screenshots::decode_file(&bytes).ok_or("Could not preview this image.")?;
        return Ok(Content::Picture(image, opens));
    }
    if !document && !git_panel::is_media_file(&name) {
        let part = server_files::read_part_via(calls, path, 0, super::attachment_preview::MAX_TEXT_PREVIEW_BYTES)?;
        if part.len == part.bytes.len() as u64 && !part.bytes.contains(&0)
            && let Ok(body) = String::from_utf8(part.bytes)
        {
            return Ok(Content::Document(body, opens));
        }
    }
    let hint = if allowed {
        "Open this file in a system app to view it."
    } else {
        "This file cannot be previewed or opened in a system app."
    };
    Ok(Content::Document(hint.into(), opens))
}

const REFUSED: &str = "This file cannot be opened in a system app.";
/// Enough of a file to see that it starts like a program.
const HEAD_BYTES: u64 = 64 * 1024;

/// Whether the content starts like a program or a launcher.
fn is_program(content: &[u8]) -> bool {
    let header = content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(content).trim_ascii_start();
    [b"#!".as_slice(), b"MZ", b"\x7fELF", b"[Desktop Entry]", b"[InternetShortcut]",
        b"\xfe\xed\xfa\xce", b"\xce\xfa\xed\xfe", b"\xfe\xed\xfa\xcf", b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe"].iter().any(|prefix| header.starts_with(prefix))
}

/// Use only the approved suffix and a plain form of the name, never a server
/// path or executable mode. Check the bytes we actually hand off, even if the
/// source changed.
fn copy_for_app(source: &Path, extension: &str, bytes: &[u8]) -> Result<AppCopy, String> {
    if is_program(bytes) {
        return Err(REFUSED.into());
    }
    let mut folder = tempfile::Builder::new();
    folder.prefix("akerflux-");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        folder.permissions(std::fs::Permissions::from_mode(0o700));
        options.mode(0o600);
    }
    let folder = folder.tempdir().map_err(|error| error.to_string())?;
    let file = folder.path().join(server_files::copy_name(source, extension));
    options.open(&file)
        .and_then(|mut copy| copy.write_all(bytes))
        .map_err(|error| error.to_string())?;
    Ok(AppCopy { file, _folder: folder })
}

/// Checks a file that an app gets as it is. `path` was canonical when its type
/// was approved, so a link put in its place since then is refused.
fn check_original(path: &Path) -> Result<(), String> {
    let same = path.canonicalize().is_ok_and(|now| now == path);
    if !same || !path.is_file() || server_files::script_command(path).is_some() {
        return Err(REFUSED.into());
    }
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(HEAD_BYTES).read_to_end(&mut head))
        .map_err(|error| error.to_string())?;
    if is_program(&head) {
        return Err(REFUSED.into());
    }
    Ok(())
}

/// `explorer.exe` cannot take a `\\?\` path and splits its argument at commas.
/// `None` for a path that it would not read as that file.
fn windows_path(path: &str) -> Option<&str> {
    let plain = path.strip_prefix(r"\\?\").unwrap_or(path);
    let drive = plain.as_bytes().get(1) == Some(&b':');
    // A name ending in a dot or space means another file without `\\?\`.
    let exact = plain.split('\\').all(|part| !part.ends_with(['.', ' ']));
    (drive && exact && !plain.contains(',')).then_some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cards_follow_rendered_links_and_leave_review_links_alone() {
        let (_, links) = crate::markdown::parse_with_links(concat!(
            "[скриншот](/work/.tmp/issue-29-design.png) ",
            "[again](akerflux-file:/work/.tmp/issue-29-design.png) ",
            "[review](akerflux-diff:/work/.tmp/issue-29-design.png) ",
            "[source](/work/src/main.rs:42) [web](https://example.com/image.png) ",
            "`[example](akerflux-file:/work/hidden.txt)`\n\n",
            "| File |\n|---|\n| [notes](<akerflux-file:/work/My notes (1).txt>) |\n",
        ));
        let files = cards(links);
        assert_eq!(files.row_count(), 2);
        let image = files.row_data(0).unwrap();
        assert_eq!(image.name, "issue-29-design.png");
        assert!(image.needs_thumbnail);
        let notes = files.row_data(1).unwrap();
        assert_eq!(notes.name, "My notes (1).txt");
        assert!(!notes.needs_thumbnail);
        assert_eq!(notes.destination, "akerflux-file:/work/My%20notes%20%281%29.txt");
        assert_eq!(parse("file:///work/test.png").unwrap().mode, Mode::Preview);
        assert_eq!(parse("akerflux-diff:/work/test.png").unwrap().mode, Mode::Diff);
        assert_eq!(parse("akerflux-diff:/work/test.rs:12").unwrap().line, Some(12));
        for bad in ["akerflux-file:relative", "akerflux-file://host/path", "akerflux-file:/x%00.png",
            "akerflux-file:https://example.com/f", "file://host/a", "akerflux-diff:/x:0"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_regular_workspace_document_can_be_copied_to_a_system_app() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("work");
        std::fs::create_dir(&workspace).unwrap();
        let path = workspace.join("report.txt");
        std::fs::write(&path, "safe text").unwrap();
        let Content::Document(text, Opens::Original) = load(&workspace, &path, false).unwrap() else { panic!() };
        assert_eq!(text, "safe text");
        let Content::Original(original) = load(&workspace, &path, true).unwrap() else { panic!() };
        assert_eq!(original, path.canonicalize().unwrap());
        check_original(&original).unwrap();
        let Content::Copy(copy) = load_via(None, &workspace, &path, true, Files::Elsewhere).unwrap() else { panic!() };
        assert_ne!(copy.file, path);
        assert_eq!(copy.file.file_name().unwrap(), "Copy of report.txt");
        assert_eq!(std::fs::read_to_string(&copy.file).unwrap(), "safe text");
        assert_eq!(copy.file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let gone = copy.file.clone();
        drop(copy);
        assert!(!gone.parent().unwrap().exists());
        // What changed after the type was approved is checked again.
        for body in ["#!/bin/sh\necho bad", "\u{feff} [Desktop Entry]", "MZ"] {
            std::fs::write(&original, body).unwrap();
            assert!(check_original(&original).is_err(), "{body}");
        }
        std::fs::remove_file(&original).unwrap();
        assert!(check_original(&original).is_err());
        let other = workspace.join("other.py");
        std::fs::write(&other, "print(1)").unwrap();
        symlink(&other, &original).unwrap();
        assert!(check_original(&original).is_err());
        std::fs::remove_file(&original).unwrap();
        std::fs::write(&original, "safe text").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(load(&workspace, &path, true).is_err());
        assert!(check_original(&original).is_err());
        let outside = dir.path().join("outside.pdf");
        std::fs::write(&outside, "outside").unwrap();
        let escape = workspace.join("inside.pdf");
        symlink(&outside, &escape).unwrap();
        for bad in [&workspace, &outside, &escape] {
            assert!(load(&workspace, bad, false).is_err());
            assert!(load(&workspace, bad, true).is_err());
        }
        for (name, body) in [
            ("run.cmd", "echo bad"), ("tool.py", "print(1)"), ("launch.desktop", "[Desktop Entry]"),
            ("script.txt", "#!/bin/sh\necho bad"), ("binary.pdf", "\x7fELF"), ("other.txt", "MZ\0"),
            ("run.lnk", "shortcut"), ("renamed.txt", "[Desktop Entry]\nExec=bad"),
        ] {
            let path = workspace.join(name);
            std::fs::write(&path, body).unwrap();
            for files in [Files::Here, Files::Elsewhere] {
                let refused = match load_via(None, &workspace, &path, true, files) {
                    Ok(Content::Original(original)) => check_original(&original).is_err(),
                    result => result.is_err(),
                };
                assert!(refused, "{name}");
            }
        }
        for (name, original) in [("page.md", true), ("table.CSV", true), ("shot.png", true),
            ("report.pdf", false), ("sheet.xlsx", false), ("sound.wav", false)] {
            let path = workspace.join(name);
            std::fs::write(&path, "data").unwrap();
            let content = load(&workspace, &path, true).unwrap();
            assert_eq!(matches!(content, Content::Original(_)), original, "{name}");
            if let Content::Copy(copy) = content {
                assert_eq!(copy.file.file_name().unwrap().to_str().unwrap(), format!("Copy of {name}"));
            }
        }
        std::fs::write(workspace.join("main.rs"), "fn main() {}").unwrap();
        assert!(load(&workspace, &workspace.join("main.rs"), true).is_err());
    }

    #[test]
    fn the_windows_opener_gets_only_a_path_that_it_reads_as_that_file() {
        assert_eq!(windows_path(r"\\?\C:\work\my notes.md"), Some(r"C:\work\my notes.md"));
        for path in [r"\\?\UNC\host\share\notes.md", r"\\?\C:\a,b\notes.md",
            r"\\?\C:\dir.\notes.md", r"\\?\C:\dir \notes.md"] {
            assert_eq!(windows_path(path), None, "{path}");
        }
    }

    #[test]
    fn previews_and_system_copies_read_the_server_even_when_the_local_path_exists() {
        use desktop_sync::{Call, FileBytes, ServerCalls};
        struct Server;
        impl ServerCalls for Server {
            fn call(&self, call: &Call) -> Result<serde_json::Value, String> {
                match call {
                    Call::Locate { workspace, path } if path.starts_with(workspace) => {
                        Ok(serde_json::json!({ "path": path, "dir": false, "script": null }))
                    }
                    Call::ReadFile { path, offset, .. } => {
                        let bytes = if path.ends_with("tool.txt") {
                            b"#!/bin/sh\necho bad".to_vec()
                        } else if path.ends_with("screen.png") {
                            let mut bytes = std::io::Cursor::new(Vec::new());
                            image::RgbaImage::new(17, 9).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
                            bytes.into_inner()
                        } else {
                            b"from server".to_vec()
                        };
                        let len = bytes.len() as u64;
                        let start = *offset as usize;
                        // Exercise more than one server read for a full copy.
                        let end = if path.ends_with("copy.pdf") { (start + 4).min(bytes.len()) } else { bytes.len() };
                        serde_json::to_value(FileBytes { len, bytes: bytes[start..end].to_vec() })
                            .map_err(|error| error.to_string())
                    }
                    _ => Err("denied on server".into()),
                }
            }
        }
        let server: desktop_sync::Calls = std::sync::Arc::new(Server);
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path();
        let get = |name: &str, external| load_via(Some(&server), workspace, &workspace.join(name), external, Files::Elsewhere).unwrap();
        std::fs::write(workspace.join("notes.txt"), "local text").unwrap();
        let Content::Document(text, Opens::ServerCopy) = get("notes.txt", false) else { panic!() };
        assert_eq!(text, "from server");
        let Content::Picture(image, Opens::ServerCopy) = get("screen.png", false) else { panic!() };
        assert_eq!(image.width(), 17);
        let Content::Copy(copy) = get("copy.pdf", true) else { panic!() };
        assert_eq!(std::fs::read_to_string(copy.file).unwrap(), "from server");
        // Over SSH a text document and a picture stay copies.
        for name in ["notes.txt", "screen.png"] {
            let Content::Copy(copy) = get(name, true) else { panic!("{name}") };
            assert_eq!(copy.file.file_name().unwrap().to_str().unwrap(), format!("Copy of {name}"));
        }
        // A WSL server is on this computer: its originals open, after the
        // server said how they start, and nothing is called a copy.
        let wsl = |name: &str, external| {
            load_via(Some(&server), workspace, &workspace.join(name), external, Files::Wsl("Ubuntu"))
        };
        for name in ["notes.txt", "screen.png"] {
            let Ok(Content::Original(original)) = wsl(name, true) else { panic!("{name}") };
            assert_eq!(original, workspace.join(name));
        }
        assert!(matches!(wsl("notes.txt", false), Ok(Content::Document(_, Opens::Original))));
        assert!(wsl("tool.txt", true).is_err(), "a program is not opened");
        // A name Windows cannot open, and other documents, stay copies.
        assert!(matches!(wsl("a:b.txt", true), Ok(Content::Copy(_))));
        assert!(matches!(wsl("copy.pdf", false), Ok(Content::Document(_, Opens::LocalCopy))));
    }
}
