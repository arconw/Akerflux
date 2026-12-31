use super::{
    AppWindow, DraftAttachment, DraftSelection, Shared, ViewState, current_thread, refresh,
    screenshots, sync_rows,
};
use crate::app::Controller;
use crate::domain::{Attachment, AttachmentContent, Screenshot, ThreadId};
use i_slint_core::{platform::Clipboard, window::WindowInner};
use slint::{ComponentHandle, Image, SharedString};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI32, AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ATTACHMENTS: usize = 50;
const LONG_PASTE_BYTES: usize = 4096;
const LONG_PASTE_LINES: usize = 24;
const PASTED_TEXT_LABEL_CHARS: usize = 24;
pub(crate) const MAX_PASTE_BYTES: usize = 100 * 1024 * 1024;
const PASTED_TEXT_DIR: &str = "pasted-text";
static PASTED_TEXT_COUNTER: AtomicU64 = AtomicU64::new(0);
static ADDED_COUNTER: AtomicI32 = AtomicI32::new(0);

/// The number that makes the attachment strip scroll to a new card.
pub(super) fn next_added() -> i32 {
    ADDED_COUNTER.fetch_add(1, Ordering::Relaxed) + 1
}

pub(super) struct NewAttachment {
    pub(super) content: AttachmentContent,
    pub(super) preview: Option<Image>,
}

impl NewAttachment {
    fn image(draft: screenshots::DraftScreenshot) -> Self {
        Self {
            content: AttachmentContent::Image(draft.image),
            preview: Some(draft.preview),
        }
    }

    fn text(text: String) -> Self {
        Self {
            content: AttachmentContent::Text(text.into()),
            preview: None,
        }
    }

    fn file(path: PathBuf) -> Self {
        Self {
            content: AttachmentContent::File(path),
            preview: None,
        }
    }
}

pub(super) fn files(paths: Vec<PathBuf>) -> Result<Vec<NewAttachment>, &'static str> {
    paths
        .into_iter()
        .map(|path| {
            // A script log that an SSH server keeps is attached as the server's file.
            let present = path.is_file() || crate::server_files::is_server_file(&path);
            // A Windows window cannot put a Linux path into a URL; the server does.
            let named = url::Url::from_file_path(&path).is_ok()
                || crate::server_files::server_paths_are_foreign() && crate::server_files::is_absolute(&path);
            if !present || !named {
                return Err("Select existing local files.");
            }
            if path.to_str().is_none() {
                return Err("The file path is not valid UTF-8.");
            }
            Ok(NewAttachment::file(path))
        })
        .collect()
}

/// The files or the picture in the clipboard, if it has any.
pub(super) fn clipboard_files(
    ui: &AppWindow,
) -> Result<Option<Vec<NewAttachment>>, &'static str> {
    use slint::winit_030::WinitWindowAccessor;

    // Without a real window, as in tests, the system clipboard is not ours.
    if ui.window().has_winit_window()
        && let Ok(mut clipboard) = arboard::Clipboard::new()
    {
        if let Ok(paths) = clipboard.get().file_list()
            && !paths.is_empty()
        {
            return files(paths).map(Some);
        }
        if let Some(image) = screenshots::read_clipboard(&mut clipboard)? {
            return Ok(Some(vec![NewAttachment::image(image)]));
        }
    }
    Ok(None)
}

pub(super) fn paste(
    ui: &AppWindow,
    paste_dir: Option<&Path>,
) -> Result<Vec<NewAttachment>, &'static str> {
    if let Some(items) = clipboard_files(ui)? {
        crate::diagnostics::record("clipboard", || format!(
            "operation=paste handler=composer_attachment file_or_image_items={}", items.len()
        ));
        return Ok(items);
    }
    let text = WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard);
    super::diagnostics_ui::payload("paste", "composer_probe", "read", text.as_deref());
    if let Some(text) = text
        && (text.len() >= LONG_PASTE_BYTES
            || text.lines().take(LONG_PASTE_LINES).count() == LONG_PASTE_LINES)
    {
        crate::diagnostics::record("clipboard", || {
            "operation=paste handler=composer_attachment kind=text".into()
        });
        return Ok(vec![pasted_text_attachment(text, paste_dir)?]);
    }
    Ok(Vec::new())
}

fn check_paste_size(bytes: usize) -> Result<(), &'static str> {
    if bytes > MAX_PASTE_BYTES {
        Err("Pasted text can be up to 100 MiB. Split or trim the text before pasting.")
    } else {
        Ok(())
    }
}

fn pasted_text_attachment(
    text: String,
    paste_dir: Option<&Path>,
) -> Result<NewAttachment, &'static str> {
    check_paste_size(text.len())?;
    if text.len() <= Attachment::MAX_INLINE_TEXT_BYTES {
        return Ok(NewAttachment::text(text));
    }
    let paste_dir = paste_dir
        .ok_or("Could not locate the Akerflux profile directory to save the pasted text.")?;
    let path = write_pasted_text(paste_dir, &text)
        .map_err(|_| "Could not save the pasted text to the Akerflux profile.")?;
    Ok(NewAttachment::file(path))
}

fn write_pasted_text(profile_dir: &Path, text: &str) -> std::io::Result<PathBuf> {
    let directory = profile_dir.join(PASTED_TEXT_DIR);
    fs::create_dir_all(&directory)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    loop {
        let counter = PASTED_TEXT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!("paste-{stamp}-{counter}.txt"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(text.as_bytes()) {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
}

fn is_pasted_file(directory: &Path, path: &Path) -> bool {
    path.parent() == Some(directory)
        && path.extension().is_some_and(|extension| extension == "txt")
        && path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("paste-"))
}

pub(super) fn cleanup_pasted_files(paste_dir: Option<&Path>, paths: &[PathBuf]) {
    let Some(paste_dir) = paste_dir else {
        return;
    };
    let directory = paste_dir.join(PASTED_TEXT_DIR);
    for path in paths {
        if is_pasted_file(&directory, path) {
            let _ = fs::remove_file(path);
        }
    }
}

#[derive(Default)]
pub(super) struct Draft {
    pub text: SharedString,
    attachments: Vec<(Attachment, DraftAttachment)>,
    deleted_pastes: HashMap<PathBuf, tempfile::TempPath>,
    next_id: u64,
}

impl Draft {
    pub fn rows(&self, text: &str) -> Vec<DraftAttachment> {
        let mut rows = self
            .attachments
            .iter()
            .filter_map(|(item, row)| text.find(&item.marker).map(|pos| (pos, row)))
            .collect::<Vec<_>>();
        rows.sort_by_key(|(pos, _)| *pos);
        rows.into_iter().map(|(_, row)| row.clone()).collect()
    }

    pub fn payload(&self) -> Vec<Attachment> {
        self.attachments
            .iter()
            .map(|(item, _)| item.clone())
            .collect()
    }

    pub fn file_paths(&self) -> Vec<PathBuf> {
        self.attachments
            .iter()
            .filter_map(|(item, _)| match &item.content {
                AttachmentContent::File(path) => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn insert(
        &mut self,
        text: &str,
        anchor: i32,
        cursor: i32,
        items: Vec<NewAttachment>,
        supports_images: Option<bool>,
    ) -> Result<(SharedString, i32, Vec<PathBuf>), &'static str> {
        let (anchor, cursor) = self.normalize_selection(text, anchor, cursor, cursor);
        let start = anchor.min(cursor) as usize;
        let end = anchor.max(cursor) as usize;
        let keeps = |item: &Attachment| item.is_in(&text[..start]) || item.is_in(&text[end..]);
        let existing = self.attachments.iter().filter(|(item, _)| keeps(item));
        if existing.clone().count() + items.len() > MAX_ATTACHMENTS {
            return Err("A draft can have up to 50 attachments.");
        }
        let contents = existing
            .map(|(item, _)| &item.content)
            .chain(items.iter().map(|item| &item.content));
        let mut has_images = false;
        let mut image_bytes = 0;
        for content in contents {
            if let AttachmentContent::Image(image) = content {
                has_images = true;
                image_bytes += image.base64().len();
            }
        }
        if has_images && supports_images == Some(false) {
            return Err("This agent does not accept images.");
        }
        if image_bytes > Screenshot::MAX_TOTAL_ENCODED_LEN {
            return Err("These screenshots are too large to send together.");
        }

        let mut edited = String::from(&text[..start]);
        if edited
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        {
            edited.push(' ');
        }
        let mut removed_files = Vec::new();
        self.attachments.retain(|(item, _)| {
            let keep = keeps(item);
            if !keep && let AttachmentContent::File(path) = &item.content {
                removed_files.push(path.clone());
            }
            keep
        });
        for path in &removed_files {
            self.deleted_pastes.remove(path);
        }
        for item in items {
            let marker = match &item.content {
                AttachmentContent::Image(_) => loop {
                    self.next_id += 1;
                    let marker = format!("[image {}]", self.next_id);
                    if !self.marker_used(&marker, text) {
                        break marker;
                    }
                },
                AttachmentContent::File(path) => {
                    let detail = short_filename(path);
                    loop {
                        self.next_id += 1;
                        let marker = format!("[file {}: {detail}]", self.next_id);
                        if !self.marker_used(&marker, text) {
                            break marker;
                        }
                    }
                }
                AttachmentContent::Text(pasted) => {
                    let label = text_marker_label(pasted);
                    self.unique_marker(&label, text)
                }
            };
            let preview = match &item.content {
                AttachmentContent::File(path) => screenshots::file_preview(path),
                _ => item.preview,
            };
            let row = DraftAttachment {
                marker: marker.as_str().into(),
                is_image: preview.is_some(),
                preview: preview.unwrap_or_default(),
                added: next_added(),
            };
            edited.push_str(&marker);
            edited.push(' ');
            self.attachments.push((
                Attachment {
                    marker,
                    content: item.content,
                },
                row,
            ));
        }
        if text[end..].starts_with(char::is_whitespace) {
            edited.pop();
        }
        let cursor = edited.len() as i32;
        edited.push_str(&text[end..]);
        Ok((edited.into(), cursor, removed_files))
    }

    pub fn remove(
        &mut self,
        text: &str,
        marker: &str,
        mut selection: DraftSelection,
    ) -> (SharedString, DraftSelection, Vec<PathBuf>) {
        let Some(index) = self
            .attachments
            .iter()
            .position(|(item, _)| item.marker == marker)
        else {
            return (text.into(), selection, Vec::new());
        };
        let (removed, _) = self.attachments.remove(index);
        let removed_files = match &removed.content {
            AttachmentContent::File(path) => {
                self.deleted_pastes.remove(path);
                vec![path.clone()]
            }
            _ => Vec::new(),
        };
        let mut edited = String::from(text);
        // Walk from right to left so the earlier offsets stay valid.
        for (start, _) in text.rmatch_indices(marker) {
            let mut end = start + marker.len();
            if text[end..].starts_with(' ')
                && (start == 0 || text[..start].ends_with(char::is_whitespace))
            {
                end += 1;
            }
            edited.replace_range(start..end, "");
            let len = (end - start) as i32;
            let start = start as i32;
            selection.anchor -= (selection.anchor - start).clamp(0, len);
            selection.cursor -= (selection.cursor - start).clamp(0, len);
        }
        (edited.into(), selection, removed_files)
    }

    pub fn normalize_selection(
        &self,
        text: &str,
        anchor: i32,
        cursor: i32,
        previous_cursor: i32,
    ) -> (i32, i32) {
        let anchor = byte_offset(text, anchor) as i32;
        let cursor = byte_offset(text, cursor) as i32;
        let previous = byte_offset(text, previous_cursor) as i32;
        let spans = self.marker_spans(text);
        if anchor == cursor {
            let mut offset = cursor;
            for &(start, end) in &spans {
                if (start as i32) < offset && offset < (end as i32) {
                    offset = if previous < offset {
                        end as i32
                    } else if previous > offset {
                        start as i32
                    } else if offset - start as i32 <= end as i32 - offset {
                        start as i32
                    } else {
                        end as i32
                    };
                    break;
                }
            }
            return (offset, offset);
        }
        let forward = anchor <= cursor;
        let (mut low, mut high) = if forward {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        for (start, end) in spans {
            if start < low as usize && (low as usize) < end {
                low = start as i32;
            }
            if start < high as usize && (high as usize) < end {
                high = end as i32;
            }
        }
        if forward { (low, high) } else { (high, low) }
    }

    fn adjacent_marker_selection(
        &self,
        text: &str,
        selection: DraftSelection,
        backspace: bool,
    ) -> DraftSelection {
        if selection.anchor != selection.cursor {
            return selection;
        }
        let offset = byte_offset(text, selection.cursor);
        let found = self.marker_spans(text).into_iter().find(|&(start, end)| {
            if backspace { end == offset } else { start == offset }
        });
        let Some((start, mut end)) = found else { return selection };
        if text[end..].starts_with(' ')
            && (start == 0 || text[..start].ends_with(char::is_whitespace))
        {
            end += 1;
        }
        DraftSelection { anchor: start as i32, cursor: end as i32 }
    }

    fn marker_spans(&self, text: &str) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        for (item, _) in &self.attachments {
            if !item.marker.is_empty() {
                spans.extend(text.match_indices(&item.marker)
                    .map(|(start, marker)| (start, start + marker.len())));
            }
        }
        spans.sort_unstable();
        spans
    }

    /// Remove deleted pastes from their attachment paths while the native
    /// editor can still undo the edit. The temporary backup owns the bytes.
    fn sync_pasted_files(&mut self, text: &str, paste_dir: Option<&Path>) -> std::io::Result<()> {
        let Some(paste_dir) = paste_dir else { return Ok(()) };
        let directory = paste_dir.join(PASTED_TEXT_DIR);
        for (item, _) in &self.attachments {
            let AttachmentContent::File(path) = &item.content else { continue };
            if !is_pasted_file(&directory, path) {
                continue;
            }
            if item.is_in(text) {
                if let Some(backup) = self.deleted_pastes.remove(path)
                    && let Err(error) = backup.persist_noclobber(path)
                {
                    self.deleted_pastes.insert(path.clone(), error.path);
                    return Err(error.error);
                }
            } else if !self.deleted_pastes.contains_key(path) && path.is_file() {
                let backup = tempfile::NamedTempFile::new_in(&directory)?.into_temp_path();
                fs::rename(path, &backup)?;
                self.deleted_pastes.insert(path.clone(), backup);
            }
        }
        Ok(())
    }

    pub fn prune(&mut self, text: &str) -> Vec<PathBuf> {
        let mut removed_files = Vec::new();
        self.attachments.retain(|(item, _)| {
            let keep = item.is_in(text);
            if !keep && let AttachmentContent::File(path) = &item.content {
                removed_files.push(path.clone());
            }
            keep
        });
        removed_files
    }

    fn marker_used(&self, marker: &str, text: &str) -> bool {
        text.contains(marker)
            || self
                .attachments
                .iter()
                .any(|(item, _)| item.marker == marker)
    }

    fn unique_marker(&self, label: &str, text: &str) -> String {
        let marker = format!("[{label}]");
        if !self.marker_used(&marker, text) {
            return marker;
        }
        for suffix in 2.. {
            let marker = format!("[{label} {suffix}]");
            if !self.marker_used(&marker, text) {
                return marker;
            }
        }
        unreachable!("suffix search is unbounded")
    }
}

fn byte_offset(text: &str, offset: i32) -> usize {
    text.floor_char_boundary(offset.max(0) as usize)
}

fn text_marker_label(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let mut label: String = chars.by_ref().take(PASTED_TEXT_LABEL_CHARS).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    if label.is_empty() {
        return "pasted text".to_owned();
    }
    label
        .chars()
        .map(|character| match character {
            '[' => '(',
            ']' => ')',
            character if character.is_control() => ' ',
            character => character,
        })
        .collect()
}

fn short_filename(path: &std::path::Path) -> String {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let mut chars = name.chars().map(|c| {
        if c.is_control() || matches!(c, '[' | ']') {
            '_'
        } else {
            c
        }
    });
    let mut label: String = chars.by_ref().take(64).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

pub(super) fn refresh_attachments(ui: &AppWindow, view: &ViewState, id: Option<ThreadId>) {
    let rows = id
        .and_then(|id| view.drafts.get(&id))
        .map(|draft| draft.rows(ui.get_draft_text().as_str()))
        .unwrap_or_default();
    sync_rows(&view.draft_attachments, rows);
}

pub(super) fn append_with_file(
    ui: &AppWindow,
    view: &mut ViewState,
    id: ThreadId,
    context: &str,
    path: PathBuf,
) -> Result<(), &'static str> {
    let items = files(vec![path])?;
    let draft = ui.get_draft_text();
    let text = if draft.is_empty() {
        context.to_owned()
    } else {
        format!("{draft}\n\n{context}")
    };
    let end = text.len() as i32;
    let (text, _, _) = view.drafts.entry(id).or_default().insert(&text, end, end, items, None)?;
    ui.set_draft_text(text);
    refresh_attachments(ui, view, Some(id));
    Ok(())
}

pub(super) fn discard(view: &mut ViewState, id: ThreadId) {
    if let Some(draft) = view.drafts.remove(&id) {
        cleanup_pasted_files(view.paste_dir.as_deref(), &draft.file_paths());
    }
}

fn insert_attachments(
    ui: &AppWindow,
    view: &mut ViewState,
    id: ThreadId,
    anchor: i32,
    cursor: i32,
    items: Result<Vec<NewAttachment>, &'static str>,
    supports_images: Option<bool>,
) -> i32 {
    let edited = items.and_then(|items| {
        if items.is_empty() {
            return Ok(None);
        }
        view.drafts
            .entry(id)
            .or_default()
            .insert(
                ui.get_draft_text().as_str(),
                anchor,
                cursor,
                items,
                supports_images,
            )
            .map(Some)
    });
    match edited {
        Ok(Some((text, cursor, removed))) => {
            cleanup_pasted_files(view.paste_dir.as_deref(), &removed);
            ui.set_draft_text(text);
            ui.set_startup_notice("".into());
            refresh_attachments(ui, view, Some(id));
            cursor
        }
        Ok(None) => -1,
        Err(error) => {
            ui.set_startup_notice(error.into());
            -2
        }
    }
}

/// Saves the text of the queued message that is being edited.
fn save_queue_edit(ui: &AppWindow, controller: &Shared<Controller>, id: ThreadId) {
    let editing = ui.get_editing_queue();
    let entry = controller.borrow().thread(id).and_then(|thread| {
        thread.queue.iter().find(|entry| entry.id.to_string() == editing.as_str()).map(|entry| entry.id)
    });
    if let Some(entry) = entry {
        // An empty text is refused, which keeps the old one.
        controller.borrow_mut().edit_queue(id, entry, ui.get_editing_text().to_string());
    }
}

/// Sends the typed message; with `all`, it and the queue go to the agent at
/// once, interrupting its turn. Returns whether the input may be cleared.
fn submit(
    ui: &AppWindow,
    controller: &Shared<Controller>,
    view: &Shared<ViewState>,
    text: &str,
    all: bool,
) -> bool {
    let Some(id) = current_thread(ui, &view.borrow()) else {
        return false;
    };
    let restored = {
        let mut view = view.borrow_mut();
        let paste_dir = view.paste_dir.clone();
        view.drafts.get_mut(&id).map_or(Ok(()), |draft| {
            draft.sync_pasted_files(text, paste_dir.as_deref())
        })
    };
    if let Err(error) = restored {
        ui.set_startup_notice(format!("Could not restore the pasted attachment. {error}").into());
        return false;
    }
    let is_child = controller
        .borrow()
        .thread(id)
        .is_some_and(|thread| thread.subagent.is_some());
    let empty = text.trim().is_empty()
        && !view
            .borrow()
            .drafts
            .get(&id)
            .is_some_and(|draft| draft.attachments.iter().any(|(item, _)| item.is_in(text)));
    if all {
        save_queue_edit(ui, controller, id);
    }
    if all && empty {
        // Nothing typed: only the queue is sent.
        let result = controller.borrow_mut().send_all(id, None, false);
        match result {
            // The edit is saved, also when nothing of the queue is to be sent.
            Ok(_) => ui.set_editing_queue("".into()),
            Err(error) => ui.set_startup_notice(error.to_string().into()),
        }
        refresh(ui, &controller.borrow(), &mut view.borrow_mut());
        return false;
    }
    if is_child {
        if empty {
            return false;
        }
        view.borrow_mut().child_confirm = Some(super::PendingChildSend {
            thread: id,
            text: text.to_string(),
            all,
        });
        ui.set_startup_notice("".into());
        refresh(ui, &controller.borrow(), &mut view.borrow_mut());
        return false;
    }
    let attachments = view
        .borrow()
        .drafts
        .get(&id)
        .map(Draft::payload)
        .unwrap_or_default();
    let result = {
        let mut controller = controller.borrow_mut();
        if all {
            controller.send_all(id, Some((text.to_string(), attachments)), false)
        } else {
            controller.send_with_attachments(id, text.to_string(), attachments)
        }
    };
    match result {
        Ok(true) => {
            ui.set_startup_notice("".into());
            if all {
                ui.set_editing_queue("".into());
            }
            let mut view = view.borrow_mut();
            if let Some(mut draft) = view.drafts.remove(&id) {
                let removed = draft.prune(text);
                cleanup_pasted_files(view.paste_dir.as_deref(), &removed);
            }
            refresh_attachments(ui, &view, Some(id));
        }
        Ok(false) => return false,
        Err(error) => {
            ui.set_startup_notice(error.to_string().into());
            refresh(ui, &controller.borrow(), &mut view.borrow_mut());
            return false;
        }
    }
    refresh(ui, &controller.borrow(), &mut view.borrow_mut());
    true
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<ViewState>) {
    ui.on_has_dropped_files(|data| data.has_file_paths());
    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_drop_files(move |data, selection| {
            let Some(ui) = weak.upgrade() else { return -1 };
            let mut view = view.borrow_mut();
            let Some(id) = view.current else { return -1 };
            let Ok(paths) = data.file_paths() else {
                return -1;
            };
            insert_attachments(
                &ui,
                &mut view,
                id,
                selection.anchor,
                selection.cursor,
                files(paths.map(std::path::Path::to_path_buf).collect()),
                None,
            )
        });
    }

    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        ui.on_paste_attachment(move |anchor, cursor| {
            crate::diagnostics::record("clipboard", || format!(
                "operation=paste handler=composer selection_bytes={}", anchor.abs_diff(cursor),
            ));
            let Some(ui) = weak.upgrade() else { return -1 };
            let (id, paste_dir) = {
                let view = view.borrow();
                (view.current, view.paste_dir.clone())
            };
            let Some(id) = id else {
                return -1;
            };
            let supports_images = controller.borrow().supports_screenshots(id);
            let items = paste(&ui, paste_dir.as_deref());
            if items.is_err() {
                crate::diagnostics::record("error", || "area=clipboard action=paste_attachment".into());
            }
            insert_attachments(
                &ui,
                &mut view.borrow_mut(),
                id,
                anchor,
                cursor,
                items,
                supports_images,
            )
        });
    }

    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_attach_files(move |anchor, cursor| {
            let Some(ui) = weak.upgrade() else { return -1 };
            let Some(id) = view.borrow().current else {
                return -1;
            };
            let mut dialog = rfd::FileDialog::new()
                .set_parent(&ui.window().window_handle())
                .set_title("Attach files");
            let workspace = ui.get_workspace();
            if std::path::Path::new(workspace.as_str()).is_dir() {
                dialog = dialog.set_directory(workspace.as_str());
            }
            let Some(paths) = dialog.pick_files() else {
                return -1;
            };
            if view.borrow().current != Some(id) {
                return -1;
            }
            insert_attachments(
                &ui,
                &mut view.borrow_mut(),
                id,
                anchor,
                cursor,
                files(paths),
                None,
            )
        });
    }

    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_draft_edited(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut view = view.borrow_mut();
            let id = view.current;
            let paste_dir = view.paste_dir.clone();
            if let Some(draft) = id.and_then(|id| view.drafts.get_mut(&id))
                && let Err(error) = draft.sync_pasted_files(&ui.get_draft_text(), paste_dir.as_deref())
            {
                ui.set_startup_notice(format!("Could not update the pasted attachment. {error}").into());
            }
            refresh_attachments(&ui, &view, id);
        });
    }

    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_normalize_draft_selection(move |selection, previous| {
            let Some(ui) = weak.upgrade() else { return selection };
            let view = view.borrow();
            let Some(draft) = view.current.and_then(|id| view.drafts.get(&id)) else {
                return selection;
            };
            let (anchor, cursor) = draft.normalize_selection(
                &ui.get_draft_text(), selection.anchor, selection.cursor, previous,
            );
            DraftSelection { anchor, cursor }
        });
    }

    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_adjacent_draft_marker_selection(move |selection, backspace| {
            let Some(ui) = weak.upgrade() else { return selection };
            let view = view.borrow();
            let Some(draft) = view.current.and_then(|id| view.drafts.get(&id)) else {
                return selection;
            };
            draft.adjacent_marker_selection(&ui.get_draft_text(), selection, backspace)
        });
    }

    {
        let (weak, view) = (ui.as_weak(), view.clone());
        ui.on_remove_draft_attachment(move |marker, selection| {
            let Some(ui) = weak.upgrade() else {
                return selection;
            };
            let mut view = view.borrow_mut();
            let Some(id) = view.current else {
                return selection;
            };
            let paste_dir = view.paste_dir.clone();
            let Some(draft) = view.drafts.get_mut(&id) else {
                return selection;
            };
            let (text, selection, removed) =
                draft.remove(ui.get_draft_text().as_str(), marker.as_str(), selection);
            cleanup_pasted_files(paste_dir.as_deref(), &removed);
            ui.set_draft_text(text);
            refresh_attachments(&ui, &view, Some(id));
            selection
        });
    }

    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        ui.on_send(move |text| -> bool {
            weak.upgrade()
                .is_some_and(|ui| submit(&ui, &controller, &view, &text, false))
        });
    }

    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        ui.on_send_all(move |text| -> bool {
            weak.upgrade()
                .is_some_and(|ui| submit(&ui, &controller, &view, &text, true))
        });
    }

    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        ui.on_child_confirm_send(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let pending = view.borrow_mut().child_confirm.take();
            let Some(pending) = pending else {
                refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
                return;
            };
            let id = pending.thread;
            if controller.borrow().selection() != Some(id) {
                refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
                return;
            }
            let attachments = view
                .borrow()
                .drafts
                .get(&id)
                .map(Draft::payload)
                .unwrap_or_default();
            let result = {
                let mut controller = controller.borrow_mut();
                if pending.all {
                    controller.send_all(id, Some((pending.text, attachments)), true)
                } else {
                    controller.send_child_from_user_with_attachments(id, pending.text, attachments)
                }
            };
            match result {
                Ok(true) => {
                    ui.set_startup_notice("".into());
                    ui.set_draft_text("".into());
                    if pending.all {
                        ui.set_editing_queue("".into());
                    }
                    let mut view = view.borrow_mut();
                    discard(&mut view, id);
                    refresh_attachments(&ui, &view, Some(id));
                    refresh(&ui, &controller.borrow(), &mut view);
                }
                Ok(false) => {
                    refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
                }
                Err(error) => {
                    ui.set_startup_notice(error.to_string().into());
                    refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
                }
            }
        });
    }

    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        ui.on_child_confirm_cancel(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            view.borrow_mut().child_confirm = None;
            refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".tmp/akerflux-tests/attachments");
        fs::create_dir_all(&root).expect("test root");
        tempfile::Builder::new()
            .prefix("draft-")
            .tempdir_in(root)
            .expect("temporary profile")
    }

    fn draft_with_texts(texts: &[&str]) -> (Draft, String, Vec<String>) {
        let mut draft = Draft::default();
        let mut text = String::new();
        for value in texts {
            let (edited, _, _) = draft
                .insert(
                    &text,
                    text.len() as i32,
                    text.len() as i32,
                    vec![NewAttachment::text((*value).to_owned())],
                    None,
                )
                .expect("insert text attachment");
            text = edited.to_string();
        }
        let markers = draft
            .payload()
            .into_iter()
            .map(|item| item.marker)
            .collect();
        (draft, text, markers)
    }

    #[test]
    fn large_pasted_text_is_written_to_the_profile() {
        let dir = scratch();
        let text = "long line\n".repeat(Attachment::MAX_INLINE_TEXT_BYTES / 8);
        let item = pasted_text_attachment(text.clone(), Some(dir.path())).expect("large paste");
        match item.content {
            AttachmentContent::File(path) => {
                assert_eq!(
                    path.parent(),
                    Some(dir.path().join(PASTED_TEXT_DIR).as_path())
                );
                assert_eq!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("txt")
                );
                assert_eq!(fs::read_to_string(&path).expect("pasted file"), text);
            }
            _ => panic!("large pasted text must be a file attachment"),
        }
        let item = pasted_text_attachment("small".into(), Some(dir.path())).expect("small paste");
        assert!(matches!(item.content, AttachmentContent::Text(_)));
    }

    #[test]
    fn pasted_text_ceiling_is_enforced_with_a_clear_error() {
        assert!(check_paste_size(MAX_PASTE_BYTES).is_ok());
        assert_eq!(
            check_paste_size(MAX_PASTE_BYTES + 1),
            Err("Pasted text can be up to 100 MiB. Split or trim the text before pasting.")
        );
    }

    #[test]
    fn text_marker_labels_use_the_first_line_and_disambiguate() {
        assert_eq!(
            text_marker_label("  \n  Lorem   ipsum\ndolor sit"),
            "Lorem ipsum"
        );
        assert_eq!(
            text_marker_label("Lorem ipsum dolor sit amet"),
            "Lorem ipsum dolor sit am…"
        );
        let (_, text, markers) =
            draft_with_texts(&["Lorem ipsum dolor sit amet", "Lorem ipsum dolor sit amet"]);
        assert_eq!(markers[0], "[Lorem ipsum dolor sit am…]");
        assert_eq!(markers[1], "[Lorem ipsum dolor sit am… 2]");
        assert!(text.contains(&markers[0]));
        assert!(text.contains(&markers[1]));
    }

    #[test]
    fn pasted_text_marker_differs_from_the_same_words_in_the_draft() {
        let typed = "see [Long context] ";
        let end = typed.len() as i32;
        let pasted = "Long context\nbody";
        let mut draft = Draft::default();
        let (text, _, _) = draft
            .insert(
                typed,
                end,
                end,
                vec![NewAttachment::text(pasted.to_owned())],
                None,
            )
            .expect("insert text attachment");
        assert_eq!(text, "see [Long context] [Long context 2] ");
    }

    #[test]
    fn caret_and_selection_normalization_skip_whole_markers() {
        let (draft, text, markers) = draft_with_texts(&["alpha", "beta"]);
        let start = text.find(markers[0].as_str()).expect("first marker") as i32;
        let end = start + markers[0].len() as i32;

        assert_eq!(
            draft.normalize_selection(&text, start + 1, start + 1, start - 1),
            (end, end),
            "moving right out of a marker lands after it"
        );
        assert_eq!(
            draft.normalize_selection(&text, end - 1, end - 1, end + 1),
            (start, start),
            "moving left out of a marker lands before it"
        );
        assert_eq!(
            draft.normalize_selection(&text, start + 1, end - 1, end - 1),
            (start, end),
            "partial selections expand to the whole marker"
        );
        assert_eq!(
            draft.normalize_selection(&text, end - 1, start + 1, start + 1),
            (end, start),
            "reverse selections keep their direction"
        );
    }

    #[test]
    fn deleting_either_edge_removes_a_paste_and_undo_restores_its_file() {
        for backspace in [true, false] {
            let dir = scratch();
            let path = write_pasted_text(dir.path(), "pasted body").expect("write pasted text");
            let mut draft = Draft::default();
            let (attached, _, _) = draft
                .insert("", 0, 0, vec![NewAttachment::file(path.clone())], None)
                .expect("insert file attachment");
            let marker = draft.payload()[0].marker.clone();
            let cursor = if backspace { marker.len() as i32 } else { 0 };
            let selection = draft.adjacent_marker_selection(
                &attached, DraftSelection { anchor: cursor, cursor }, backspace,
            );
            let mut edited = attached.to_string();
            edited.replace_range(selection.anchor as usize..selection.cursor as usize, "");
            assert_eq!(edited, "");
            draft.sync_pasted_files(&edited, Some(dir.path())).unwrap();
            assert!(draft.rows(&edited).is_empty());
            assert!(!path.exists());

            draft.sync_pasted_files(&attached, Some(dir.path())).unwrap();
            assert_eq!(draft.rows(&attached).len(), 1);
            assert_eq!(fs::read_to_string(&path).unwrap(), "pasted body");

            draft.sync_pasted_files(&edited, Some(dir.path())).unwrap();
            drop(draft);
            assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 0);
        }
    }
}
