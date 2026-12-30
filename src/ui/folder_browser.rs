//! Chooses a folder of the server in a window over SSH or WSL, where a system dialog
//! would show this computer's folders. Folders are read in the background,
//! one [`Call::Folders`] per folder shown.

use super::{AppWindow, FolderBrowserModel, Shared};
use crate::app::Controller;
use crate::desktop_sync::{Call, Calls, FOLDERS_PROTOCOL, FolderListing, call_as};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

/// Gets the chosen folder and what it is for, as `browse` named it.
pub(super) type Chosen = Rc<dyn Fn(&AppWindow, &str, String)>;

#[derive(Default)]
struct State {
    purpose: String,
    listing: Option<FolderListing>,
    pending: Option<Receiver<Result<FolderListing, String>>>,
}

/// Turns the browser on for a window whose server is over SSH or in WSL.
pub(super) fn attach(ui: &AppWindow, controller: &Shared<Controller>, chosen: Chosen) {
    let Some(server) = crate::desktop_sync::window_server().filter(|server| server.target.is_some()) else {
        return;
    };
    let controller = controller.clone();
    let protocol = move || controller.borrow().remote_hello().map_or(0, |hello| hello.protocol);
    attach_with(ui, &server.label, server.calls.clone(), protocol, chosen);
}

/// `protocol` gives the server's protocol, once the window knows it.
pub(super) fn attach_with(
    ui: &AppWindow,
    label: &str,
    calls: Calls,
    protocol: impl Fn() -> u32 + 'static,
    chosen: Chosen,
) {
    let model = ui.global::<FolderBrowserModel>();
    model.set_remote(true);
    model.set_server(label.into());
    let state = Rc::new(RefCell::new(State::default()));
    let label = label.to_owned();

    model.on_browse({
        let (weak, state, calls) = (ui.as_weak(), state.clone(), calls.clone());
        move |purpose, initial| {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<FolderBrowserModel>();
            {
                let mut state = state.borrow_mut();
                state.purpose = purpose.to_string();
                state.listing = None;
            }
            show(&model, initial.as_str(), &[], false, false);
            model.set_open(true);
            if protocol() < FOLDERS_PROTOCOL {
                model.set_error(
                    format!(
                        "The server on {label} runs an older Akerflux that cannot list its folders. \
                         Type the folder above, or update the server in Settings → Servers."
                    )
                    .into(),
                );
                return;
            }
            // A folder that is gone, such as a moved workspace, starts the
            // browser at the nearest folder above it.
            load(&model, &state, &calls, starts(Path::new(initial.as_str())));
        }
    });
    let go = {
        let (weak, state, calls) = (ui.as_weak(), state.clone(), calls.clone());
        move |path: PathBuf| {
            if let Some(ui) = weak.upgrade() {
                load(&ui.global::<FolderBrowserModel>(), &state, &calls, vec![path]);
            }
        }
    };
    model.on_go({
        let go = go.clone();
        move |path| go(PathBuf::from(path.trim()))
    });
    model.on_home({
        let go = go.clone();
        move || go(PathBuf::new())
    });
    model.on_enter({
        let (go, state) = (go.clone(), state.clone());
        move |name| {
            let folder = state.borrow().listing.as_ref().map(|listing| crate::server_files::join(&listing.path, name.as_str()));
            if let Some(folder) = folder {
                go(folder);
            }
        }
    });
    model.on_up({
        let (weak, go) = (ui.as_weak(), go.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let path = PathBuf::from(ui.global::<FolderBrowserModel>().get_path().as_str());
            if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                go(parent.to_owned());
            }
        }
    });
    model.on_cancel({
        let (weak, state) = (ui.as_weak(), state.clone());
        move || {
            state.borrow_mut().pending = None;
            if let Some(ui) = weak.upgrade() {
                ui.global::<FolderBrowserModel>().set_open(false);
            }
        }
    });
    model.on_choose({
        let (weak, state, calls) = (ui.as_weak(), state.clone(), calls.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let model = ui.global::<FolderBrowserModel>();
            let typed = model.get_path().trim().to_owned();
            let shown = state.borrow().listing.as_ref().map(|listing| listing.path.clone());
            // A path typed but not opened yet must be a folder there.
            let folder = match shown.filter(|shown| shown.as_os_str() == typed.as_str()) {
                Some(shown) => shown,
                None => match call_as::<Option<PathBuf>>(calls.as_ref(), Call::Folder { path: typed.clone().into() }) {
                    Ok(Some(folder)) => folder,
                    Ok(None) => {
                        model.set_error(format!("{typed} is not a folder on {}.", model.get_server()).into());
                        return;
                    }
                    Err(error) => {
                        model.set_error(error.into());
                        return;
                    }
                },
            };
            let purpose = std::mem::take(&mut state.borrow_mut().purpose);
            model.set_open(false);
            chosen(&ui, &purpose, folder.display().to_string());
        }
    });

    let timer = Timer::default();
    let weak = ui.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let Some(ui) = weak.upgrade() else { return };
        let result = {
            let state = state.borrow();
            let Some(pending) = state.pending.as_ref() else { return };
            match pending.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("The server did not answer.".to_owned()),
            }
        };
        let model = ui.global::<FolderBrowserModel>();
        let mut state = state.borrow_mut();
        state.pending = None;
        model.set_loading(false);
        match result {
            Ok(listing) => {
                show(&model, &listing.path.display().to_string(), &listing.folders, listing.more, listing.parent.is_some());
                state.listing = Some(listing);
            }
            Err(error) => model.set_error(error.into()),
        }
    });
    // The timer lives as long as the window.
    std::mem::forget(timer);
}

/// `initial`, then the folders above it, then the home folder.
fn starts(initial: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = initial.ancestors().filter(|path| !path.as_os_str().is_empty()).map(Path::to_path_buf).collect();
    paths.truncate(4);
    paths.push(PathBuf::new());
    paths
}

/// Reads the first of `paths` that the server lists.
fn load(model: &FolderBrowserModel, state: &Rc<RefCell<State>>, calls: &Calls, paths: Vec<PathBuf>) {
    if let Some(path) = paths.first() {
        model.set_path(path.display().to_string().into());
    }
    model.set_error("".into());
    model.set_loading(true);
    let (sender, receiver) = channel();
    state.borrow_mut().pending = Some(receiver);
    let calls = calls.clone();
    std::thread::spawn(move || {
        let mut result = Err("No folder to show.".to_owned());
        for path in paths {
            result = call_as::<FolderListing>(calls.as_ref(), Call::Folders { path });
            if result.is_ok() {
                break;
            }
        }
        let _ = sender.send(result);
    });
}

fn show(model: &FolderBrowserModel, path: &str, folders: &[String], more: bool, parent: bool) {
    model.set_path(path.into());
    let folders: Vec<SharedString> = folders.iter().map(SharedString::from).collect();
    model.set_folders(ModelRc::from(Rc::new(VecModel::from(folders))));
    model.set_more(more);
    model.set_has_parent(parent);
    model.set_error("".into());
}
