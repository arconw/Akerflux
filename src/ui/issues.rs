//! The Issues tab, the dialog of one issue, and their part of the project
//! settings.

use super::{
    AppWindow, CategoryExecutors, DraftAttachment, ExecutorRow, IssueReply, IssueRow, IssueStatus,
    IssuesModel, ProjectSettingsModel, Shared, ViewState, attachment_preview, draft, insert_at_selection, screenshots, sync_rows,
};
use crate::app::Controller;
use crate::domain::{AttachmentContent, Screenshot, ThreadId};
use crate::issues::{
    Author, Board, Cache, Change, Details, Entry, Executor, FILES, Listing, Status,
    executors_text, file_links, link_target, link_to,
};
use crate::project_storage::Contents;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const TAB: i32 = 4;
const GIT_TAB: i32 = 1;
/// How often the open tab looks for files that changed without Akerflux.
const RECHECK: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct IssuesUi {
    /// The folder of the selected chat, and the project it stands for.
    project: Option<(PathBuf, PathBuf)>,
    revision: Option<u64>,
    read_at: Option<Instant>,
    cache: Cache,
    listing: Listing,
    /// What the user folded or unfolded, by project and status.
    folds: HashMap<(PathBuf, String), bool>,
    rows: Rc<VecModel<IssueRow>>,
    cards: Rc<VecModel<DraftAttachment>>,
    replies: Rc<VecModel<IssueReply>>,
    executors: Rc<VecModel<ExecutorRow>>,
    /// The tab was open when the user went to a project without issues.
    left: bool,
    dialog: Option<Dialog>,
}

struct Dialog {
    project: PathBuf,
    id: Option<u64>,
    folder: Option<PathBuf>,
    was: Fields,
    /// Pasted pictures. They are written with the issue.
    pictures: Vec<(String, Screenshot)>,
    previews: HashMap<PathBuf, Option<Image>>,
    /// Whether dictation belongs to this dialog.
    voice: bool,
}

#[derive(Clone, Default, PartialEq)]
struct Fields {
    title: String,
    status: String,
    category: String,
    text: String,
    /// Empty when those of the category count.
    executors: Vec<Executor>,
}

/// What the user chose in the rows of a list.
fn chosen(rows: &ModelRc<ExecutorRow>) -> Vec<Executor> {
    let entry = |row: ExecutorRow| Executor {
        name: row.name.into(),
        when: Some(row.condition.trim().to_owned()).filter(|when| !when.is_empty()),
    };
    rows.iter().map(entry).collect()
}

fn executor_row(contents: &Contents, entry: &Executor) -> ExecutorRow {
    let members = contents.members(&entry.name);
    let gone = members.iter().flatten().any(|(_, role)| role.is_none());
    let setup = |(name, role): &(&str, Option<&crate::project_storage::Role>)| match role {
        Some(role) if contents.role(&entry.name).is_some() => role.setup(),
        Some(role) => format!("{name}: {}", role.setup()),
        None => format!("{name}: there is no such role"),
    };
    let detail = match &members {
        _ if entry.name.is_empty() => String::new(),
        None => "There is no role or group with this name.".into(),
        Some(members) => members.iter().map(setup).collect::<Vec<_>>().join(" · "),
    };
    ExecutorRow {
        name: entry.name.as_str().into(),
        condition: entry.when.as_deref().unwrap_or_default().into(),
        missing: gone || members.is_none() && !entry.name.is_empty(),
        detail: detail.into(),
    }
}

/// Fills the menu of roles and groups.
fn show_setups(model: &IssuesModel<'_>, contents: &Contents) {
    let groups = contents.groups.iter().map(|group| (&group.name, "Groups"));
    let roles = contents.roles.iter().map(|role| (&role.name, "Roles"));
    let (names, kinds) = groups
        .chain(roles)
        .map(|(name, kind)| (SharedString::from(name), SharedString::from(kind)))
        .unzip::<_, _, Vec<_>, Vec<_>>();
    if names.iter().cloned().eq(model.get_setups().iter())
        && kinds.iter().cloned().eq(model.get_setup_kinds().iter())
    {
        return;
    }
    let kind_count = !contents.groups.is_empty() as i32 + !contents.roles.is_empty() as i32;
    model.set_setups(self::model(names));
    model.set_setup_kinds(self::model(kinds));
    model.set_setup_kind_count(kind_count);
}

/// Changes a row of a list. Returns whether the action is one for a list.
fn change_rows(rows: &mut Vec<ExecutorRow>, action: &str, row: usize) -> bool {
    match action {
        "add" => rows.push(ExecutorRow::default()),
        "remove" if row < rows.len() => drop(rows.remove(row)),
        "up" if row > 0 && row < rows.len() => rows.swap(row, row - 1),
        "down" if row + 1 < rows.len() => rows.swap(row, row + 1),
        _ => return false,
    }
    true
}

/// Puts the chosen role or group into a row and keeps its condition.
fn choose(model: &IssuesModel<'_>, contents: &Contents, rows: &ModelRc<ExecutorRow>, row: i32, option: i32) {
    let (Ok(row), Ok(option)) = (usize::try_from(row), usize::try_from(option)) else { return };
    let names = model.get_setups();
    if let (Some(name), Some(old)) = (names.row_data(option), rows.row_data(row)) {
        let condition = old.condition;
        let entry = Executor { name: name.into(), when: None };
        rows.set_row_data(row, ExecutorRow { condition, ..executor_row(contents, &entry) });
    }
}

/// Shows what the category in the dialog says about executors.
fn show_inherited(model: &IssuesModel<'_>, board: &Board) {
    let category = model.get_category();
    let (name, list) = board.executors_of(&category).unwrap_or_default();
    model.set_inherited_from(name.into());
    model.set_inherited(executors_text(list).into());
}

impl Fields {
    fn shown(model: &IssuesModel<'_>) -> Self {
        let status = usize::try_from(model.get_status()).ok();
        let status = status.and_then(|row| model.get_statuses().row_data(row));
        Self {
            title: model.get_title().trim().into(),
            status: status.unwrap_or_default().into(),
            category: model.get_category().trim().into(),
            text: model.get_text().into(),
            executors: match model.get_own_executors() {
                true => chosen(&model.get_executors()),
                false => Vec::new(),
            },
        }
    }
}

impl Dialog {
    /// The file behind a link. A picture that is not saved yet has none.
    fn target(&self, path: &Path) -> PathBuf {
        link_target(path, &self.project, self.folder.as_deref())
    }

    fn picture(&self, path: &Path) -> Option<&Screenshot> {
        let name = path.strip_prefix(FILES).ok()?.to_str()?;
        self.pictures.iter().find(|(known, _)| known == name).map(|(_, picture)| picture)
    }

    fn preview(&mut self, path: &Path) -> Option<Image> {
        if let Some(known) = self.previews.get(path) {
            return known.clone();
        }
        let preview = match self.picture(path) {
            Some(picture) => screenshots::preview(picture),
            None => screenshots::file_preview(&self.target(path)),
        };
        self.previews.insert(path.to_owned(), preview.clone());
        preview
    }

    fn free_picture_name(&self) -> String {
        let taken = |name: &str| {
            self.pictures.iter().any(|(known, _)| known == name)
                || self
                    .folder
                    .as_ref()
                    .is_some_and(|folder| folder.join(FILES).join(name).symlink_metadata().is_ok())
        };
        (1..).map(|number| format!("image-{number}.png")).find(|name| !taken(name)).unwrap_or_default()
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn list_rows(listing: &Listing, folded: impl Fn(&Status) -> bool) -> Vec<IssueRow> {
    let mut statuses = listing.board.statuses.clone();
    // Files that somebody wrote by hand can have any status.
    for issue in &listing.issues {
        if !statuses.iter().any(|status| status.name == issue.status) {
            statuses.push(Status { name: issue.status.clone(), ..Default::default() });
        }
    }
    let mut rows = Vec::new();
    for status in &statuses {
        let here = || listing.issues.iter().filter(|issue| issue.status == status.name);
        let count = here().count();
        if count == 0 {
            continue;
        }
        let folded = folded(status);
        rows.push(IssueRow {
            kind: "status".into(),
            text: status.name.as_str().into(),
            count: count as i32,
            folded,
            // A folded status must not hide that somebody waits.
            waiting: folded && here().any(|issue| issue.waiting),
            ..Default::default()
        });
        if folded {
            continue;
        }
        let mut categories = listing.board.categories.iter().map(Some).collect::<Vec<_>>();
        let mut others = here()
            .filter_map(|issue| issue.category.as_ref())
            .filter(|name| !listing.board.categories.contains(name))
            .collect::<Vec<_>>();
        others.sort();
        others.dedup();
        categories.extend(others.into_iter().map(Some));
        let grouped = here().any(|issue| issue.category.is_some());
        for category in categories.into_iter().chain([None]) {
            let mut issues = here().filter(|issue| issue.category.as_ref() == category).peekable();
            if grouped && issues.peek().is_some() {
                rows.push(IssueRow {
                    kind: "category".into(),
                    text: category.map_or("No category", String::as_str).into(),
                    ..Default::default()
                });
            }
            rows.extend(issues.map(|issue| IssueRow {
                kind: "issue".into(),
                id: issue.id as i32,
                text: issue.title.as_str().into(),
                waiting: issue.waiting,
                ..Default::default()
            }));
        }
    }
    rows
}

fn time_text(at: u64) -> String {
    i64::try_from(at)
        .ok()
        .and_then(|at| chrono::DateTime::<chrono::Utc>::from_timestamp(at, 0))
        .map(|time| time.with_timezone(&chrono::Local).format("%b %-d, %H:%M").to_string())
        .unwrap_or_default()
}

fn reply_row(controller: &Controller, project: &Path, entry: &Entry) -> IssueReply {
    let is_move = entry.text.is_empty();
    // A number can mean another chat after a repository moved to this machine.
    let open = |author: &Author| {
        controller.project_of(author.chat).is_some_and(|found| found == project)
    };
    let work = entry.work.as_ref().or(entry.author.as_ref().filter(|_| !is_move));
    let chat = work.filter(|author| open(author));
    let title = match chat {
        Some(author) => controller.thread(author.chat).map(|thread| thread.title.clone()),
        None => entry.work.as_ref().map(|author| author.title.clone()),
    };
    let moved = match (&entry.from, &entry.to, &entry.work) {
        (Some(from), Some(to), Some(_)) => format!("moved it from {from} to {to} for"),
        (Some(from), Some(to), None) => format!("moved it from {from} to {to}"),
        _ => "gave it to".into(),
    };
    IssueReply {
        author: entry.author.as_ref().map_or("You", |author| author.title.as_str()).into(),
        time: time_text(entry.at).into(),
        text: entry.text.as_str().into(),
        r#move: if is_move { moved.into() } else { "".into() },
        chat: chat.map_or(0, |author| author.chat.get() as i32),
        chat_title: title.unwrap_or_default().into(),
        commit: entry.commit.iter().flat_map(|commit| commit.chars()).take(10).collect::<String>().into(),
        diff: !is_move && (entry.commit.is_some() || chat.is_some()),
    }
}

impl IssuesUi {
    fn publish(&self, ui: &AppWindow) {
        let Some((_, project)) = &self.project else { return };
        let rows = list_rows(&self.listing, |status| {
            let chosen = self.folds.get(&(project.clone(), status.name.clone()));
            chosen.copied().unwrap_or(status.folded)
        });
        sync_rows(&self.rows, rows);
        let model = ui.global::<IssuesModel>();
        let waiting = self.listing.issues.iter().filter(|issue| issue.waiting).count();
        model.set_waiting_count(waiting as i32);
        model.set_mark(self.listing.board.mark.clone().unwrap_or_default().into());
    }

    /// Shows what agents did to the open issue, and keeps what the user typed.
    fn follow(&mut self, ui: &AppWindow, controller: &Controller) {
        let Some(dialog) = &mut self.dialog else { return };
        let Some(id) = dialog.id else { return };
        let Ok(details) = controller.issues().read(&dialog.project, id) else { return };
        let model = ui.global::<IssuesModel>();
        show_replies(&model, &self.replies, controller, &dialog.project, &details);
        if details.issue.executors != dialog.was.executors {
            if Fields::shown(&model).executors == dialog.was.executors {
                let list = &details.issue.executors;
                show_executors(&model, controller, &dialog.project, &self.executors, list);
            }
            dialog.was.executors = details.issue.executors.clone();
        }
        if details.issue.status != dialog.was.status {
            let shown = Fields::shown(&model).status;
            if shown == dialog.was.status {
                model.set_status(status_row(&model, &details.issue.status));
            }
            dialog.was.status = details.issue.status;
        }
    }
}

fn show_executors(
    model: &IssuesModel<'_>,
    controller: &Controller,
    project: &Path,
    rows: &VecModel<ExecutorRow>,
    list: &[Executor],
) {
    let contents = controller.project_contents(project);
    show_setups(model, &contents);
    rows.set_vec(list.iter().map(|entry| executor_row(&contents, entry)).collect::<Vec<_>>());
    model.set_own_executors(!list.is_empty());
}

fn show_replies(
    model: &IssuesModel<'_>,
    rows: &VecModel<IssueReply>,
    controller: &Controller,
    project: &Path,
    details: &Details,
) {
    let entries = details.entries.iter().map(|entry| reply_row(controller, project, entry));
    sync_rows(rows, entries.collect());
    model.set_waiting(details.issue.waiting);
    let worker = controller.issue_worker(project, details).and_then(|id| controller.thread(id));
    model.set_worker(match worker {
        Some(chat) => format!("Wakes #{} “{}”.", chat.id.get(), chat.title).into(),
        None => "No chat works on this issue yet.".into(),
    });
}

fn status_row(model: &IssuesModel<'_>, status: &str) -> i32 {
    let statuses = model.get_statuses();
    statuses.iter().position(|name| name == status).map_or(-1, |row| row as i32)
}

/// Called from the UI poll loop. It reads files only when the project has
/// issues, and then only after a change or while the tab is open.
pub(super) fn sync(ui: &AppWindow, controller: &Controller, state: &mut IssuesUi) {
    let folder = controller
        .selection()
        .and_then(|id| controller.thread(id))
        .map(|thread| thread.workspace.as_path());
    let changed_project = state.project.as_ref().map(|(folder, _)| folder.as_path()) != folder;
    if changed_project {
        state.project = folder.map(|folder| {
            (folder.to_owned(), crate::store::ProjectSettings::workspace_key(folder))
        });
        state.cache.clear();
        state.listing = Listing::default();
    }
    let model = ui.global::<IssuesModel>();
    let project = state.project.as_ref().map(|(_, project)| project.clone());
    let project = project.filter(|project| controller.issues().enabled(project));
    let available = project.is_some();
    if model.get_available() != available {
        model.set_available(available);
    }
    if !available && ui.get_right_tab() == TAB {
        ui.set_right_tab(GIT_TAB);
        state.left = true;
    } else if available && std::mem::take(&mut state.left) && ui.get_right_tab() == GIT_TAB {
        ui.set_right_tab(TAB);
    }
    let Some(project) = project else {
        if state.rows.row_count() > 0 || state.revision.is_some() {
            state.rows.set_vec(Vec::new());
            state.cache.clear();
            state.listing = Listing::default();
            state.revision = None;
            model.set_waiting_count(0);
        }
        return;
    };
    let revision = controller.issues_revision();
    let visible = ui.get_right_visible() && ui.get_right_tab() == TAB || state.dialog.is_some();
    let due = visible && state.read_at.is_none_or(|read| read.elapsed() >= RECHECK);
    if !changed_project && state.revision == Some(revision) && !due {
        return;
    }
    state.revision = Some(revision);
    state.read_at = Some(Instant::now());
    let place = controller.issues().settings(&project).folder;
    let place = place.map_or("Akerflux profile".into(), |folder| folder.display().to_string());
    model.set_place(place.into());
    match controller.issues().list(&project, &mut state.cache) {
        Ok(listing) => {
            state.listing = listing;
            model.set_error("".into());
        }
        Err(error) => {
            state.listing = Listing::default();
            model.set_error(error.into());
        }
    }
    state.publish(ui);
    if state.dialog.is_some() {
        let contents = controller.project_contents(&project);
        show_setups(&model, &contents);
        // A role can change while the dialog is open.
        let rows = state.executors.iter().map(|row| {
            let entry = Executor { name: row.name.into(), when: None };
            ExecutorRow { condition: row.condition, ..executor_row(&contents, &entry) }
        });
        sync_rows(&state.executors, rows.collect());
        show_inherited(&model, &state.listing.board);
    }
    state.follow(ui, controller);
}

fn refresh_cards(ui: &AppWindow, state: &mut IssuesUi) {
    let Some(dialog) = &mut state.dialog else { return };
    let text = ui.global::<IssuesModel>().get_text();
    let cards = file_links(&text)
        .into_iter()
        .map(|link| {
            let preview = dialog.preview(&link.path);
            DraftAttachment {
                marker: link.label.into(),
                is_image: preview.is_some(),
                preview: preview.unwrap_or_default(),
            }
        })
        .collect();
    sync_rows(&state.cards, cards);
}

/// Puts text at the caret of the description.
fn insert(ui: &AppWindow, state: &mut IssuesUi, insertion: &str) {
    let model = ui.global::<IssuesModel>();
    let text = model.get_text();
    let edited = insert_at_selection(&text, model.get_anchor(), model.get_cursor(), insertion);
    show_text(ui, state, edited.text, edited.cursor);
}

fn show_text(ui: &AppWindow, state: &mut IssuesUi, text: SharedString, cursor: i32) {
    let model = ui.global::<IssuesModel>();
    model.set_text(text);
    model.set_anchor(cursor);
    model.set_cursor(cursor);
    model.set_caret_token(model.get_caret_token().wrapping_add(1));
    refresh_cards(ui, state);
}

fn insert_links(ui: &AppWindow, state: &mut IssuesUi, links: &[String]) {
    let model = ui.global::<IssuesModel>();
    let (text, at) = (model.get_text(), model.get_anchor().min(model.get_cursor()).max(0));
    let before = text.get(..at as usize).and_then(|before| before.chars().last());
    let space = if before.is_some_and(|last| !last.is_whitespace()) { " " } else { "" };
    insert(ui, state, &format!("{space}{} ", links.join(" ")));
}

fn attach_paths(ui: &AppWindow, state: &mut IssuesUi, paths: Vec<PathBuf>) {
    let Some(project) = state.dialog.as_ref().map(|dialog| dialog.project.clone()) else { return };
    let model = ui.global::<IssuesModel>();
    match draft::files(paths) {
        Ok(items) => attach(ui, state, &project, items),
        Err(error) => model.set_problem(error.into()),
    }
}

fn attach(
    ui: &AppWindow,
    state: &mut IssuesUi,
    project: &Path,
    items: Vec<draft::NewAttachment>,
) {
    let mut links = Vec::new();
    for item in items {
        match item.content {
            AttachmentContent::Image(picture) => {
                let Some(dialog) = &mut state.dialog else { return };
                let name = dialog.free_picture_name();
                links.push(link_to(&Path::new(FILES).join(&name), project, true));
                dialog.previews.insert(Path::new(FILES).join(&name), item.preview);
                dialog.pictures.push((name, picture));
            }
            AttachmentContent::File(path) => links.push(link_to(&path, project, false)),
            AttachmentContent::Text(text) => links.push(text.to_string()),
        }
    }
    ui.global::<IssuesModel>().set_problem("".into());
    insert_links(ui, state, &links);
}

/// Puts a transcript into the issue if its dialog started the dictation.
pub(super) fn insert_voice(ui: &AppWindow, state: &mut IssuesUi, text: &str) -> bool {
    let ours = state.dialog.as_ref().is_some_and(|dialog| dialog.voice);
    if ours {
        insert(ui, state, text);
    }
    ours
}

fn open_dialog(
    ui: &AppWindow,
    controller: &Controller,
    state: &mut IssuesUi,
    id: Option<u64>,
) -> Result<(), String> {
    let Some((_, project)) = state.project.clone() else { return Ok(()) };
    let model = ui.global::<IssuesModel>();
    let board = controller.issues().board(&project)?;
    let mut statuses = board.statuses.iter().map(|status| status.name.clone()).collect::<Vec<_>>();
    let details = id.map(|id| controller.issues().read(&project, id)).transpose()?;
    let was = match &details {
        Some(details) => Fields {
            title: details.issue.title.clone(),
            status: details.issue.status.clone(),
            category: details.issue.category.clone().unwrap_or_default(),
            text: details.text.clone(),
            executors: details.issue.executors.clone(),
        },
        None => Fields { status: statuses.first().cloned().unwrap_or_default(), ..Default::default() },
    };
    if !statuses.contains(&was.status) {
        statuses.push(was.status.clone());
    }
    model.set_statuses(self::model(statuses.into_iter().map(SharedString::from).collect()));
    model.set_status(status_row(&model, &was.status));
    model.set_number(id.unwrap_or(0) as i32);
    model.set_title(was.title.as_str().into());
    model.set_category(was.category.as_str().into());
    show_executors(&model, controller, &project, &state.executors, &was.executors);
    show_inherited(&model, &board);
    model.set_text(was.text.as_str().into());
    model.set_anchor(was.text.len() as i32);
    model.set_cursor(was.text.len() as i32);
    model.set_answer("".into());
    model.set_problem("".into());
    model.set_question("".into());
    match &details {
        Some(details) => show_replies(&model, &state.replies, controller, &project, details),
        None => {
            state.replies.set_vec(Vec::new());
            model.set_waiting(false);
        }
    }
    state.dialog = Some(Dialog {
        project,
        id,
        folder: details.map(|details| details.folder),
        was,
        pictures: Vec::new(),
        previews: HashMap::new(),
        voice: false,
    });
    refresh_cards(ui, state);
    model.set_open(true);
    Ok(())
}

/// Whether closing the dialog would lose something.
fn unsaved(ui: &AppWindow, state: &IssuesUi) -> bool {
    let model = ui.global::<IssuesModel>();
    state.dialog.as_ref().is_some_and(|dialog| Fields::shown(&model) != dialog.was)
        || !model.get_answer().trim().is_empty()
}

fn save(ui: &AppWindow, controller: &mut Controller, state: &IssuesUi) -> Result<(), String> {
    let Some(dialog) = &state.dialog else { return Ok(()) };
    let shown = Fields::shown(&ui.global::<IssuesModel>());
    let changed = |new: &str, old: &str| (new != old).then(|| new.to_owned());
    let pictures = file_links(&shown.text)
        .iter()
        .filter_map(|link| {
            let name = link.path.strip_prefix(FILES).ok()?.to_str()?.to_owned();
            let png = STANDARD.decode(dialog.picture(&link.path)?.base64()).ok()?;
            Some((name, png))
        })
        .collect();
    let new = dialog.id.is_none();
    let change = Change {
        title: changed(&shown.title, &dialog.was.title).or(new.then(|| shown.title.clone())),
        status: changed(&shown.status, &dialog.was.status),
        category: changed(&shown.category, &dialog.was.category),
        text: changed(&shown.text, &dialog.was.text),
        text_was: Some(dialog.was.text.clone()),
        pictures,
        executors: (shown.executors != dialog.was.executors).then(|| shown.executors.clone()),
        by_user: true,
        ..Default::default()
    };
    // What the category names can be copied while one of its roles is missing.
    let board = controller.issues().board(&dialog.project)?;
    let inherited = board.executors_of(&dialog.was.category).unwrap_or_default().1;
    let known = [&*dialog.was.executors, inherited].concat();
    controller.check_executors(&dialog.project, &shown.executors, &known)?;
    let Some(id) = dialog.id else {
        return controller.change_issues(|store| store.create(&dialog.project, &change)).map(drop);
    };
    controller.change_issue_for_user(&dialog.project, id, &change)?;
    send_answer(ui, controller, &dialog.project, id)
}

/// Sends the reply that the user typed, if there is one.
fn send_answer(
    ui: &AppWindow,
    controller: &mut Controller,
    project: &Path,
    id: u64,
) -> Result<(), String> {
    let model = ui.global::<IssuesModel>();
    let text = model.get_answer().trim().to_owned();
    if !text.is_empty() {
        controller.reply_for_user(project, id, Entry { text, ..Default::default() }, false)?;
        model.set_answer("".into());
    }
    Ok(())
}

/// Closes the dialog. It must not hold a borrow, because the microphone
/// callback takes its own.
fn close(ui: &AppWindow, view: &Shared<ViewState>) {
    let dialog = view.borrow_mut().issues.dialog.take();
    let model = ui.global::<IssuesModel>();
    model.set_open(false);
    model.set_question("".into());
    let busy = matches!(ui.get_voice_state().as_str(), "recording" | "transcribing");
    if busy && dialog.is_some_and(|dialog| dialog.voice) {
        ui.invoke_voice_cancel();
    }
}

fn select_chat(ui: &AppWindow, view: &Shared<ViewState>, chat: i32) -> Option<ThreadId> {
    let id = ThreadId::new(u64::try_from(chat).ok().filter(|chat| *chat > 0)?);
    let row = view.borrow().ids.iter().position(|known| *known == id)?;
    ui.invoke_select_thread(row as i32);
    Some(id)
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<ViewState>) {
    let model = ui.global::<IssuesModel>();
    {
        let state = &view.borrow().issues;
        model.set_rows(state.rows.clone().into());
        model.set_cards(state.cards.clone().into());
        model.set_replies(state.replies.clone().into());
        model.set_executors(state.executors.clone().into());
    }
    let parts = || (ui.as_weak(), controller.clone(), view.clone());
    model.on_fold({
        let (weak, _, view) = parts();
        move |status, folded| {
            let Some(ui) = weak.upgrade() else { return };
            let state = &mut view.borrow_mut().issues;
            if let Some((_, project)) = state.project.clone() {
                state.folds.insert((project, status.into()), folded);
                state.publish(&ui);
            }
        }
    });
    let open = |id: Option<u64>, (weak, controller, view): &Parts| {
        let Some(ui) = weak.upgrade() else { return };
        let state = &mut view.borrow_mut().issues;
        if let Err(error) = open_dialog(&ui, &controller.borrow(), state, id) {
            ui.global::<IssuesModel>().set_error(error.into());
        }
    };
    model.on_open_issue({
        let parts = parts();
        move |id| open(u64::try_from(id).ok(), &parts)
    });
    model.on_new_issue({
        let parts = parts();
        move || open(None, &parts)
    });
    model.on_edited({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            refresh_cards(&ui, &mut view.borrow_mut().issues);
        }
    });
    model.on_category_edited({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            show_inherited(&ui.global::<IssuesModel>(), &view.borrow().issues.listing.board);
        }
    });
    model.on_executor_action({
        let (weak, controller, view) = parts();
        move |action, row| {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<IssuesModel>();
            let state = &view.borrow().issues;
            let Some(dialog) = &state.dialog else { return };
            if matches!(action.as_str(), "own" | "inherit") {
                let category = model.get_category();
                let inherited = state.listing.board.executors_of(&category).unwrap_or_default().1;
                let list = if action == "own" { inherited } else { &[] };
                show_executors(&model, &controller.borrow(), &dialog.project, &state.executors, list);
                return;
            }
            let mut rows = state.executors.iter().collect::<Vec<_>>();
            if change_rows(&mut rows, &action, usize::try_from(row).unwrap_or(0)) {
                model.set_own_executors(!rows.is_empty());
                state.executors.set_vec(rows);
            }
        }
    });
    model.on_choose_executor({
        let (weak, controller, view) = parts();
        move |row, option| {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<IssuesModel>();
            let Some((_, project)) = view.borrow().issues.project.clone() else { return };
            let contents = controller.borrow().project_contents(&project);
            choose(&model, &contents, &model.get_executors(), row, option);
        }
    });
    model.on_add_roles({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<ProjectSettingsModel>();
            if !settings.get_open() {
                let project = view.borrow().issues.project.clone();
                let Some((_, project)) = project else { return };
                settings.invoke_open_scope(project.display().to_string().into());
            }
            settings.invoke_select_tab(super::project_storage::ROLES);
        }
    });
    model.on_paste({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return false };
            let items = match draft::clipboard_files(&ui) {
                Ok(Some(items)) => items,
                Ok(None) => return false,
                Err(error) => {
                    ui.global::<IssuesModel>().set_problem(error.into());
                    return true;
                }
            };
            let state = &mut view.borrow_mut().issues;
            if let Some(project) = state.dialog.as_ref().map(|dialog| dialog.project.clone()) {
                attach(&ui, state, &project, items);
            }
            true
        }
    });
    model.on_attach({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let folder =
                view.borrow().issues.dialog.as_ref().map(|dialog| dialog.project.clone());
            let Some(folder) = folder else { return };
            let picked = rfd::FileDialog::new()
                .set_parent(&ui.window().window_handle())
                .set_title("Attach files")
                .set_directory(folder)
                .pick_files();
            if let Some(paths) = picked {
                attach_paths(&ui, &mut view.borrow_mut().issues, paths);
            }
        }
    });
    model.on_drop_files({
        let (weak, _, view) = parts();
        move |data| {
            let (Some(ui), Ok(paths)) = (weak.upgrade(), data.file_paths()) else { return false };
            let paths = paths.map(Path::to_path_buf).collect::<Vec<_>>();
            attach_paths(&ui, &mut view.borrow_mut().issues, paths);
            true
        }
    });
    model.on_remove_card({
        let (weak, _, view) = parts();
        move |row| {
            let Some(ui) = weak.upgrade() else { return };
            let mut text = ui.global::<IssuesModel>().get_text().to_string();
            let links = file_links(&text);
            let Some(link) = usize::try_from(row).ok().and_then(|row| links.get(row)) else {
                return;
            };
            text.replace_range(link.range.clone(), "");
            let caret = link.range.start as i32;
            show_text(&ui, &mut view.borrow_mut().issues, text.into(), caret);
        }
    });
    model.on_preview_card({
        let (weak, _, view) = parts();
        move |row| {
            let Some(ui) = weak.upgrade() else { return };
            let links = file_links(&ui.global::<IssuesModel>().get_text());
            let state = &view.borrow().issues;
            let link = usize::try_from(row).ok().and_then(|row| links.get(row));
            let (Some(dialog), Some(link)) = (&state.dialog, link) else { return };
            match dialog.picture(&link.path) {
                Some(picture) => attachment_preview::show_picture(&ui, &link.label, picture),
                None => attachment_preview::show_file(&ui, &dialog.target(&link.path)),
            }
        }
    });
    model.on_voice_toggle({
        let (weak, _, view) = parts();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(dialog) = &mut view.borrow_mut().issues.dialog {
                dialog.voice = true;
            }
            ui.invoke_voice_toggle();
        }
    });
    // Runs a change, then closes the dialog or says what went wrong.
    let finish = |(weak, controller, view): &Parts, act: &Act| {
        let Some(ui) = weak.upgrade() else { return };
        let result = act(&ui, &mut controller.borrow_mut(), &view.borrow().issues);
        ui.global::<IssuesModel>().set_problem("".into());
        match result {
            Ok(true) => close(&ui, view),
            Ok(false) => {}
            Err(error) => ui.global::<IssuesModel>().set_problem(error.into()),
        }
        sync(&ui, &controller.borrow(), &mut view.borrow_mut().issues);
    };
    model.on_save({
        let parts = parts();
        move || finish(&parts, &|ui, controller, state| save(ui, controller, state).map(|()| true))
    });
    model.on_delete({
        let parts = parts();
        move || {
            finish(&parts, &|ui, controller, state| {
                ui.global::<IssuesModel>().set_question("".into());
                let Some(Dialog { project, id: Some(id), .. }) = &state.dialog else {
                    return Ok(true);
                };
                controller.change_issues(|store| store.remove(project, *id)).map(|()| true)
            });
        }
    });
    model.on_send_answer({
        let parts = parts();
        move || {
            finish(&parts, &|ui, controller, state| {
                let Some(Dialog { project, id: Some(id), .. }) = &state.dialog else {
                    return Ok(false);
                };
                send_answer(ui, controller, project, *id)?;
                Ok(false)
            });
        }
    });
    model.on_close({
        let (weak, _, view) = parts();
        move |discard| {
            let Some(ui) = weak.upgrade() else { return };
            if !discard && unsaved(&ui, &view.borrow().issues) {
                ui.global::<IssuesModel>().set_question("discard".into());
                return;
            }
            close(&ui, &view);
        }
    });
    model.on_open_chat({
        let (weak, _, view) = parts();
        move |chat| {
            let Some(ui) = weak.upgrade() else { return };
            if unsaved(&ui, &view.borrow().issues) {
                ui.global::<IssuesModel>().set_question("discard".into());
                return;
            }
            close(&ui, &view);
            select_chat(&ui, &view, chat);
        }
    });
    model.on_open_diff({
        let (weak, controller, view) = parts();
        move |chat, commit| {
            let Some(ui) = weak.upgrade() else { return };
            if unsaved(&ui, &view.borrow().issues) {
                ui.global::<IssuesModel>().set_question("discard".into());
                return;
            }
            close(&ui, &view);
            // The commit of a deleted chat is still in the same repository.
            select_chat(&ui, &view, chat);
            view.borrow_mut().git.show_changes(&ui, &controller.borrow(), &commit);
        }
    });
}

type Parts = (slint::Weak<AppWindow>, Shared<Controller>, Shared<ViewState>);
type Act<'a> = dyn Fn(&AppWindow, &mut Controller, &IssuesUi) -> Result<bool, String> + 'a;

/// Fills the project settings. What the user is editing there stays.
pub(super) fn show_settings(
    ui: &AppWindow,
    controller: &Controller,
    project: &Path,
) -> Result<(), String> {
    let model = ui.global::<IssuesModel>();
    let settings = controller.issues().settings(project);
    model.set_enabled(settings.enabled == Some(true));
    let folder = settings.folder.map(|folder| folder.display().to_string());
    model.set_folder(folder.unwrap_or_default().into());
    if !model.get_statuses_edited() {
        model.set_board(status_rows(&controller.issues().board(project)?));
    }
    if !model.get_executors_edited() {
        let contents = controller.project_contents(project);
        show_setups(&model, &contents);
        let rows = categories(controller, project)?.into_iter().map(|(name, list)| {
            let rows = list.iter().map(|entry| executor_row(&contents, entry));
            CategoryExecutors { name: name.into(), rows: self::model(rows.collect()) }
        });
        model.set_category_executors(self::model(rows.collect()));
    }
    Ok(())
}

/// Every category of the project with its executors.
fn categories(controller: &Controller, project: &Path) -> Result<Vec<(String, Vec<Executor>)>, String> {
    let store = controller.issues();
    // A project that never had issues has no folder for them.
    let Listing { board, issues } = match store.enabled(project) {
        true => store.list(project, &mut Cache::new())?,
        false => Listing { board: store.board(project)?, issues: Vec::new() },
    };
    let mut names = board.categories.clone();
    let others = board.executors.keys().cloned();
    let others = others.chain(issues.into_iter().filter_map(|issue| issue.category));
    let known = |names: &[String], name: &str| {
        names.iter().any(|known| known.to_lowercase() == name.to_lowercase())
    };
    for name in others {
        if !known(&names, &name) {
            names.push(name);
        }
    }
    let list = |name: String| {
        let list = board.executors_of(&name).map(|(_, list)| list.to_vec());
        (name, list.unwrap_or_default())
    };
    Ok(names.into_iter().map(list).collect())
}

/// One button of the executors by category. Only `save` changes the board.
pub(super) fn category_action(
    ui: &AppWindow,
    controller: &mut Controller,
    project: &Path,
    action: &str,
    category: i32,
    row: i32,
) -> Result<(), String> {
    let model = ui.global::<IssuesModel>();
    let shown = model.get_category_executors();
    if action == "save" {
        let old = categories(controller, project)?;
        let changed = shown
            .iter()
            .map(|category| (category.name.to_string(), chosen(&category.rows)))
            .filter(|(name, list)| !old.iter().any(|(known, old)| known == name && old == list))
            .collect::<Vec<_>>();
        for (name, list) in &changed {
            let known = old.iter().find(|(known, _)| known == name);
            let known = known.map(|(_, list)| list.as_slice()).unwrap_or_default();
            controller.check_executors(project, list, known)?;
        }
        controller.change_issues(|store| {
            changed.into_iter().try_for_each(|(name, list)| {
                store.set_category_executors(project, &name, list, true)
            })
        })?;
        model.set_executors_edited(false);
        return Ok(());
    }
    let place = usize::try_from(category).ok();
    let Some((place, mut entry)) = place.and_then(|place| Some((place, shown.row_data(place)?)))
    else {
        return Ok(());
    };
    let mut rows = entry.rows.iter().collect::<Vec<_>>();
    if change_rows(&mut rows, action, usize::try_from(row).unwrap_or(0)) {
        entry.rows = self::model(rows);
        shown.set_row_data(place, entry);
        model.set_executors_edited(true);
    }
    Ok(())
}

pub(super) fn choose_for_category(
    ui: &AppWindow,
    controller: &Controller,
    project: &Path,
    category: i32,
    row: i32,
    option: i32,
) {
    let model = ui.global::<IssuesModel>();
    let place = usize::try_from(category).ok();
    let entry = place.and_then(|place| model.get_category_executors().row_data(place));
    if let Some(entry) = entry {
        choose(&model, &controller.project_contents(project), &entry.rows, row, option);
        model.set_executors_edited(true);
    }
}

fn status_rows(board: &Board) -> ModelRc<IssueStatus> {
    let row = |status: &Status| IssueStatus {
        name: status.name.as_str().into(),
        was: status.name.as_str().into(),
        rule: status.rule.as_str().into(),
        folded: status.folded,
    };
    self::model(board.statuses.iter().map(row).collect())
}

/// One button of the status editor. Only `save` changes the board.
pub(super) fn board_action(
    ui: &AppWindow,
    controller: &mut Controller,
    project: &Path,
    action: &str,
    row: i32,
) -> Result<(), String> {
    let model = ui.global::<IssuesModel>();
    let mut rows = model.get_board().iter().collect::<Vec<_>>();
    let row = usize::try_from(row).unwrap_or(0);
    match action {
        "add" => rows.push(IssueStatus::default()),
        "remove" if row < rows.len() => drop(rows.remove(row)),
        "up" if row > 0 && row < rows.len() => rows.swap(row, row - 1),
        "down" if row + 1 < rows.len() => rows.swap(row, row + 1),
        "reset" => rows = status_rows(&Board::default()).iter().collect(),
        "save" => {
            let old = controller.issues().board(project)?;
            let status = |row: IssueStatus| Status {
                was: old.statuses.iter().any(|known| row.was == known.name).then(|| row.was.into()),
                name: row.name.into(),
                rule: row.rule.into(),
                folded: row.folded,
            };
            let board = Board {
                statuses: rows.into_iter().map(status).collect(),
                categories: old.categories.clone(),
                mark: old.mark.clone(),
                ..Default::default()
            };
            controller.change_issues(|store| store.set_board(project, board, true))?;
            model.set_statuses_edited(false);
            return Ok(());
        }
        _ => return Ok(()),
    }
    model.set_board(self::model(rows));
    model.set_statuses_edited(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::Issue;

    #[test]
    fn rows_follow_the_pipeline_and_a_folded_status_shows_that_somebody_waits() {
        let issue = |id, status: &str, category: Option<&str>, waiting| Issue {
            id,
            title: format!("Issue {id}"),
            status: status.into(),
            category: category.map(Into::into),
            waiting,
            executors: Vec::new(),
        };
        let listing = Listing {
            board: Board { categories: vec!["Parser".into()], ..Default::default() },
            issues: vec![
                issue(1, "Done", None, false),
                issue(2, "To do", None, false),
                issue(3, "To do", Some("Editor"), false),
                issue(4, "To do", Some("Parser"), true),
                issue(5, "Archive", None, true),
                issue(6, "Elsewhere", None, false),
            ],
        };
        let rows = list_rows(&listing, |status| status.folded);
        let shown = rows
            .iter()
            .map(|row| format!("{}{}", row.text, if row.waiting { " !" } else { "" }))
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                "To do", "Parser", "Issue 4 !", "Editor", "Issue 3", "No category", "Issue 2",
                "Done", "Issue 1", "Archive !", "Elsewhere", "Issue 6"
            ]
        );
    }
}
