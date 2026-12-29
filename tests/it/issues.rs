//! Issues of a project: the `af issue` commands, who may do what, the tab and
//! its dialog, and the project settings.

use crate::agent_tooling::Setup;
use crate::support::scratch;
use akerflux::acp::Launch;
use akerflux::agents::AgentId;
use akerflux::api::Profile;
use akerflux::app::Controller;
use akerflux::domain::ThreadId;
use akerflux::issues::{Author, Change, Entry};
use akerflux::ui::{
    AppBridge, AppWindow, GitPanelModel, IssuesModel, ProjectSettingsModel,
};
use akerflux::voice::{VoiceProvider, VoiceProviderKind, VoiceSettings};
use i_slint_backend_testing::ElementHandle;
use serde_json::json;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, DataTransfer, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const ISSUES_TAB: i32 = 4;
const SETTINGS_TAB: i32 = 8;

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[test]
fn turning_off_issues_applies_to_every_chat_of_the_project() {
    let mut setup = Setup::with_approvals(true);
    let project = setup.project.clone();
    let single = setup.chat(&project);
    assert!(setup.af(single, &["issue"]).ok().contains("were never used"));
    setup.af(single, &["issue", "off"]).ok();
    let later = setup.chat(&project);
    assert!(setup.af(later, &["issue"]).ok().contains("Issues are turned off"));
    assert_ne!(setup.af(later, &["issue", "new", "One"]).code, Some(0));
    // The user can change their mind.
    setup.af(later, &["issue", "on"]).ok();
    setup.af(later, &["issue", "new", "One"]).ok();
    assert!(setup.controller.issues().enabled(&project));
}

#[test]
fn agents_share_a_board_and_a_subagent_replies_only_in_its_own_issue() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    assert!(setup.af(lead, &["issue"]).ok().contains("were never used"));
    assert!(!setup.controller.issues().enabled(&project));

    crate::worktrees::repository(&project);
    let hash = git(&project, &["rev-parse", "HEAD"]);
    let short = &hash[..10];
    let blob = git(&project, &["rev-parse", "HEAD:file.txt"]);
    let made = setup.af(lead, &["issue", "new", "Fix the parser", "It drops `;`", "--category", "Parser"]);
    assert_eq!(made.ok(), "1\tTo do\tFix the parser\n");
    setup.af(lead, &["issue", "new", "Old thing", "--status", "archive"]).ok();
    assert!(setup.controller.issues().enabled(&project), "the first issue turns them on");
    assert!(!project.join("issues").exists(), "nothing is written into the project");
    let list = setup.af(lead, &["issue"]).ok();
    assert_eq!(list, "To do\n  1\tParser\tFix the parser\nArchive\t1 hidden, --all shows them\n");
    assert!(setup.af(lead, &["issue", "--all"]).ok().contains("  2\tOld thing"));
    let parser = setup.af(lead, &["issue", "--category", "parser", "--all"]).ok();
    assert!(parser.contains("Fix the parser") && !parser.contains("Old thing"), "{parser}");

    let child = setup.child(lead, "Developer");
    assert!(setup.af(child, &["issue", "read", "1"]).ok().contains("It drops `;`"));
    let early = setup.af(child, &["issue", "reply", "1", "Mine now"]);
    assert_ne!(early.code, Some(0));
    assert!(early.err.contains("subagent"), "{}", early.err);

    let id = child.to_string();
    let moved = setup.af(lead, &["issue", "move", "1", "in progress", "--chat", &id]).ok();
    assert_eq!(moved, "1\tIn progress\tParser\n");
    for rejected_hash in ["0000000000000000000000000000000000000000", &blob] {
        let rejected = setup.af(child, &["issue", "reply", "1", "--commit", rejected_hash, "Invalid commit"]);
        assert_ne!(rejected.code, Some(0));
        assert!(rejected.err.contains("No commit with hash"), "{}", rejected.err);
    }
    setup.af(child, &["issue", "reply", "1", "--commit", short, "Fixed and tested"]).ok();
    for args in [
        &["issue", "reply", "2", "Not mine"][..],
        &["issue", "reply", "1", "--ask", "May I?"],
        &["issue", "move", "1", "Done"],
        &["issue", "new", "Another"],
        &["issue", "off"],
        &["issue", "board", "{}"],
    ] {
        assert_ne!(setup.af(child, args).code, Some(0), "{args:?}");
    }

    setup.af(lead, &["issue", "reply", "1", "--ask", "Which release?"]).ok();
    assert!(setup.af(lead, &["issue"]).ok().contains("Fix the parser\t(Waiting for you)"));
    let read = setup.af(lead, &["issue", "read", "1"]).ok();
    let fixed = format!("Developer, commit {short}\nFixed and tested");
    assert!(!read.contains("Invalid commit"), "{read}");
    for part in ["To do -> In progress, work of #", &fixed, "Which release?"] {
        assert!(read.contains(part), "{part} is missing in {read}");
    }
    let text = fs::read_to_string(
        setup.controller.issues().read(&project, 1).unwrap().folder.join("issue.md"),
    );
    assert!(text.unwrap().ends_with("---\nIt drops `;`\n"), "replies leave the text alone");
    let delete = setup.af(lead, &["issue", "delete", "1"]);
    assert_eq!(delete.code, Some(4));
    assert!(delete.err.contains("untouched issue"), "{}", delete.err);
    setup.owner("issues.delete", json!({ "workspace": project, "issue": 2 }));
    assert!(!setup.af(lead, &["issue", "--all"]).ok().contains("Old thing"));

    // Another project has its own list, and its chats cannot be named here.
    let other = setup.project.join("docs");
    let stranger = setup.chat(&other);
    assert!(setup.af(stranger, &["issue"]).ok().contains("were never used"));
    let foreign = setup.af(lead, &["issue", "move", "1", "Test", "--chat", &stranger.to_string()]);
    assert_ne!(foreign.code, Some(0));
}

#[test]
fn a_chat_can_correct_only_its_own_untouched_issue() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let other = setup.chat(&project);

    let help = setup.af(lead, &["role", "set", "--help"]).ok();
    assert!(help.starts_with("Usage: af role set NAME CONNECTOR"), "{help}");

    setup.af(lead, &["issue", "new", "Mistake", "Original"]).ok();
    let denied = setup.af(other, &["issue", "rename", "1", "Someone else's issue"]);
    assert_ne!(denied.code, Some(0));
    assert_ne!(setup.af(other, &["issue", "delete", "1"]).code, Some(0));
    setup.af(lead, &["issue", "rename", "1", "Corrected"]).ok();
    assert!(setup.af(lead, &["issue", "read", "1"]).ok().contains("Corrected"));
    setup.af(lead, &["issue", "delete", "1"]).ok();
    assert_ne!(setup.af(lead, &["issue", "read", "1"]).code, Some(0));

    setup.af(lead, &["issue", "new", "Draft", "Original"]).ok();
    let details = setup.controller.issues().read(&project, 1).unwrap();
    let path = details.folder.join("files");
    fs::create_dir(&path).unwrap();
    let file = path.join("attachment.txt");
    fs::write(&file, "User data").unwrap();
    assert_ne!(setup.af(lead, &["issue", "delete", "1"]).code, Some(0));
    assert_eq!(fs::read_to_string(file).unwrap(), "User data");

    setup.af(lead, &["issue", "new", "Another draft", "Original"]).ok();
    for changed in ["Edited by the user", "Another draft"] {
        setup.owner("issues.edit", json!({ "workspace": project, "issue": 2, "title": changed }));
    }
    assert_ne!(setup.af(lead, &["issue", "delete", "2"]).code, Some(0));
    assert_ne!(setup.af(lead, &["issue", "rename", "2", "No"]).code, Some(0));
}

#[test]
fn an_agent_shapes_the_board_and_asks_before_it_changes_what_the_user_set() {
    let mut setup = Setup::with_approvals(true);
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let board = |names: &[&str]| {
        let statuses = names.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>();
        json!({ "statuses": statuses, "categories": ["Parser"] }).to_string()
    };
    // Its own project needs no approval, also without "Allow all".
    setup.af(lead, &["issue", "new", "One"]).ok();
    setup.af(lead, &["issue", "board", &board(&["To do", "Review"])]).ok();
    let shown = setup.af(lead, &["issue", "board"]).ok();
    assert!(shown.starts_with("To do\nReview\nCategories: Parser\n"), "{shown}");
    assert!(!shown.contains("by hand"), "{shown}");
    let used = setup.af(lead, &["issue", "board", &board(&["Review"])]);
    assert!(used.err.contains("Move it first"), "{}", used.err);

    let user = serde_json::from_str::<serde_json::Value>(&board(&["To do", "Mine"])).unwrap();
    setup.owner("issues.set_board", json!({ "workspace": project, "board": user }));
    setup.owner("issues.configure", json!({ "workspace": project, "folder": "tracker" }));
    assert!(project.join("tracker/1/issue.md").is_file(), "the issues moved along");
    assert!(setup.af(lead, &["issue", "board"]).ok().contains("The user set this by hand"));

    let wanted = board(&["To do", "Theirs"]);
    assert_eq!(setup.af(lead, &["issue", "board", &wanted]).code, Some(4));
    assert_eq!(setup.af(lead, &["issue", "off"]).code, Some(4));
    setup.af(lead, &["issue", "move", "1", "Mine"]).ok();
    setup.af(lead, &["issue", "move", "1", "To do"]).ok();

    let pending = setup.owner("permissions.pending", json!({}));
    let requests = pending["requests"].as_array().unwrap();
    let request = requests.iter().find(|request| request["capability"] == "issues.set_board");
    let request = request.unwrap_or_else(|| panic!("{pending}"));
    let decision = json!({ "request_id": request["id"], "scope": request["scope"] });
    setup.owner("permissions.approve", decision);
    // The approval covers that board and no other.
    assert_eq!(setup.af(lead, &["issue", "board", &board(&["To do", "Else"])]).code, Some(4));
    setup.af(lead, &["issue", "board", &wanted]).ok();
    assert!(setup.af(lead, &["issue", "board"]).ok().contains("Theirs"));
}

#[test]
fn allow_all_changes_issue_settings_the_user_set_without_an_approval() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    setup.owner("issues.configure", json!({ "workspace": project, "enabled": false }));
    let refused = setup.af(lead, &["issue", "new", "One"]);
    assert_ne!(refused.code, Some(0));
    assert!(refused.err.contains("Use `af issue on`"), "{}", refused.err);
    assert_eq!(first_line(&setup.af(lead, &["issue", "on"]).ok()), "on\tAkerflux profile");
    setup.af(lead, &["issue", "new", "One"]).ok();
    let board = json!({"statuses":[{"name":"To do"},{"name":"Review"}]}).to_string();
    setup.owner("issues.set_board", json!({"workspace":project, "board": {
        "statuses":[{"name":"To do"},{"name":"Working"}]
    }}));
    setup.af(lead, &["issue", "board", &board]).ok();
    assert!(setup.af(lead, &["issue", "board"]).ok().contains("Review"));
    assert_eq!(setup.owner("permissions.pending", json!({}))["requests"], json!([]));
    let outside = setup.af(lead, &["issue", "on", "--folder", "../elsewhere"]);
    assert_ne!(outside.code, Some(0));
}

pub(crate) struct Window {
    pub(crate) root: tempfile::TempDir,
    pub(crate) project: PathBuf,
    pub(crate) chat: ThreadId,
    pub(crate) controller: Rc<RefCell<Controller>>,
    pub(crate) ui: AppWindow,
    pub(crate) bridge: AppBridge,
}

impl Window {
    pub(crate) fn new() -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::with_backend()
    }

    fn with_backend() -> Self {
        let root = scratch();
        let project = root.path().canonicalize().unwrap().join("project");
        fs::create_dir(&project).unwrap();
        let launch = Arc::new(|_| {
            Ok(Launch::new(env!("CARGO_BIN_EXE_acp-fixture")).args(["--mode", "cancel"]))
        });
        let mut controller = Controller::load(None, launch);
        let profile = Profile::new(root.path().join("profile"));
        controller.open_aliases(&profile, Path::new(env!("CARGO_BIN_EXE_akerflux")));
        let mut voice = VoiceSettings::default();
        voice.providers.push(VoiceProvider {
            id: "voice-1".into(),
            name: "Fixture API".into(),
            kind: VoiceProviderKind::Api {
                base_url: "http://127.0.0.1:9".into(),
                model: "whisper-1".into(),
                key_file: None,
                keyring: false,
            },
        });
        voice.default = Some("voice-1".into());
        assert!(controller.set_voice_settings(voice));
        let chat = controller.create_thread(AgentId::OpenCode, project.clone());
        controller.select(chat);
        let controller = Rc::new(RefCell::new(controller));
        let ui = AppWindow::new().unwrap();
        ui.window().set_size(slint::LogicalSize::new(1280.0, 900.0));
        let configs = Rc::new(VecModel::default());
        ui.set_agent_configs(ModelRc::from(configs.clone()));
        let bridge = AppBridge::attach(&ui, controller.clone(), configs);
        bridge.refresh(&ui);
        Self { root, project, chat, controller, ui, bridge }
    }

    pub(crate) fn model(&self) -> IssuesModel<'_> {
        self.ui.global::<IssuesModel>()
    }

    /// The first issue of the project, with a reply of the chat.
    pub(crate) fn issue(&self, text: &str, commit: Option<String>) {
        let change = Change {
            title: Some("Fix the parser".into()),
            text: Some(text.into()),
            category: Some("Parser".into()),
            ..Default::default()
        };
        let work = Author { chat: self.chat, title: "Developer".into() };
        let entry = Entry {
            author: Some(work.clone()),
            text: "Which release?".into(),
            work: Some(work),
            commit,
            ..Default::default()
        };
        self.controller
            .borrow_mut()
            .change_issues(|store| {
                store.configure(&self.project, Some(true), None, false)?;
                store.create(&self.project, &change)?;
                store.reply(&self.project, 1, entry, true)
            })
            .unwrap();
        self.bridge.refresh(&self.ui);
    }

    pub(crate) fn saved(&self, id: u64) -> akerflux::issues::Details {
        self.controller.borrow().issues().read(&self.project, id).unwrap()
    }

    #[track_caller]
    pub(crate) fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.bridge.pump(&self.ui);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn element(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.ui, label).next()
    }
}

#[test]
fn the_tab_comes_with_the_first_issue_and_shows_only_titles() {
    let window = Window::new();
    let model = window.model();
    assert!(!model.get_available());
    window.issue("The text", None);
    assert!(model.get_available());
    assert_eq!(model.get_waiting_count(), 1);
    window.ui.set_right_tab(ISSUES_TAB);
    window.bridge.refresh(&window.ui);
    let rows = || model.get_rows().iter().map(|row| row.text.to_string()).collect::<Vec<_>>();
    assert_eq!(rows(), ["To do", "Fix the parser"]);
    let row = window.element("Fix the parser").unwrap();
    let stripes = ElementHandle::find_by_element_id(&window.ui, "IssueLine::stripe").collect::<Vec<_>>();
    assert_eq!(stripes.len(), 1);
    let stripe = &stripes[0];
    assert_eq!(stripe.size().width, 3.0);
    assert_eq!(stripe.absolute_position().y - row.absolute_position().y, 5.0);
    assert_eq!(row.size().height - stripe.size().height, 10.0);
    assert!(window.element("New issue").is_some(), "the tab is on the screen");
    window.element("To do").unwrap().invoke_accessible_default_action();
    assert_eq!(rows(), ["To do"]);
    assert!(model.get_rows().row_data(0).unwrap().waiting, "a folded status shows the mark");
    model.invoke_fold("To do".into(), false);

    // A file that somebody else changed.
    let file = window.saved(1).folder.join("issue.md");
    let content = fs::read_to_string(&file).unwrap().replace("Fix the parser", "Fix the lexer");
    fs::write(&file, content).unwrap();
    window.until("the open tab to follow the file", || rows().contains(&"Fix the lexer".into()));

    // A project without issues has no such tab, and coming back opens it again.
    let other = window.root.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let elsewhere = window.controller.borrow_mut().create_thread(AgentId::OpenCode, other);
    window.controller.borrow_mut().select(elsewhere);
    window.bridge.refresh(&window.ui);
    assert!(!model.get_available() && model.get_rows().row_count() == 0);
    assert_eq!(window.ui.get_right_tab(), 1);
    window.controller.borrow_mut().select(window.chat);
    window.bridge.refresh(&window.ui);
    assert_eq!(window.ui.get_right_tab(), ISSUES_TAB);
}

#[test]
fn right_tabs_keep_their_ids_in_display_order() {
    use slint::platform::PointerEventButton;

    let window = Window::new();
    let tabs = || {
        ElementHandle::find_by_element_id(&window.ui, "AppWindow::right-tabs")
            .next()
            .unwrap()
            .query_descendants()
            .match_type_name("Text")
            .find_all()
    };
    let assert_tabs = |expected: &[(&str, i32)]| {
        let buttons = tabs();
        assert_eq!(buttons.len(), expected.len());
        for (tab, (label, id)) in buttons.iter().zip(expected) {
            assert_eq!(tab.accessible_label().as_deref(), Some(*label));
            tab.mock_single_click(PointerEventButton::Left);
            assert_eq!(window.ui.get_right_tab(), *id, "{label}");
        }
    };

    let common = [("File Diff", 2), ("Git", 1), ("Agent", 0)];
    assert_eq!(window.ui.get_right_tab(), 1);
    assert_tabs(&common);
    window.ui.set_right_tab(2);
    window.issue("A new issue", None);
    assert_eq!(window.ui.get_right_tab(), 2);
    let with_issues = [("Issues  1", ISSUES_TAB)].into_iter().chain(common).collect::<Vec<_>>();
    assert_tabs(&with_issues);
}

#[test]
fn holding_space_dictates_into_each_issue_editor() {
    use slint::platform::PointerEventButton;

    let window = Window::new();
    window.issue("Existing description", None);
    let model = window.model();
    model.invoke_open_issue(1);
    window.bridge.set_voice_test_input(vec![0.2; 48_000], 48_000, 2, "transcript");

    for (label, reply) in [("Issue description", false), ("Issue reply", true)] {
        let input = window.element(label).unwrap();
        input.mock_single_click(PointerEventButton::Left);
        let text = if reply { model.get_answer() } else { model.get_text() };
        for event in [
            WindowEvent::KeyPressed { text: " ".into() },
            WindowEvent::KeyPressRepeated { text: " ".into() },
            WindowEvent::KeyPressRepeated { text: " ".into() },
        ] {
            window.ui.window().dispatch_event(event);
        }
        assert_eq!(window.ui.get_voice_state(), "recording", "{label}");
        assert_eq!(model.get_answer_voice(), reply);
        assert_eq!(input.accessible_value().as_deref(), Some(text.as_str()));
        window.ui.window().dispatch_event(WindowEvent::KeyReleased { text: " ".into() });
        window.until("the transcript", || window.ui.get_voice_state() == "idle");
        let text = if reply { model.get_answer() } else { model.get_text() };
        assert_eq!(text.matches("transcript").count(), 1, "{label}");
        assert!(!text.contains("  "), "{label}");
        assert!(window.ui.get_draft_text().is_empty());
    }
}

#[test]
fn the_user_edits_an_issue_with_files_and_voice_and_answers_below_it() {
    let window = Window::new();
    let model = window.model();
    window.issue("See ![shot](files/none.png)", None);
    model.invoke_open_issue(1);
    assert!(model.get_open());
    assert_eq!((model.get_title().as_str(), model.get_category().as_str()), ("Fix the parser", "Parser"));
    assert_eq!(model.get_cards().row_count(), 1);
    let reply = model.get_replies().row_data(0).unwrap();
    assert_eq!((reply.text.as_str(), reply.chat), ("Which release?", window.chat.get() as i32));
    let input = window.element("Issue description").unwrap();
    window.ui.window().dispatch_event(WindowEvent::KeyPressed { text: "!".into() });
    assert_eq!(input.accessible_value().unwrap(), "See ![shot](files/none.png)!", "typing goes on at the end");

    // Dropped files become links in the text.
    let picture = window.project.join("red.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&picture).unwrap();
    let notes = window.project.join("my notes.md");
    fs::write(&notes, "notes").unwrap();
    let mut data = DataTransfer::default();
    data.set_file_paths([picture, notes]);
    assert!(model.invoke_drop_files(data));
    let text = model.get_text().to_string();
    assert!(text.contains("[my notes.md](<my notes.md>)"), "{text}");
    assert_eq!(model.get_cards().row_count(), 3);
    assert!(model.get_cards().row_data(1).unwrap().is_image);

    // Dictation goes to the issue, not to the chat.
    window.bridge.set_voice_test_input(vec![0.2f32; 48_000], 48_000, 2, "dictated text");
    model.invoke_voice_toggle();
    assert_eq!(window.ui.get_voice_state(), "recording");
    model.invoke_voice_toggle();
    window.until("the transcript", || window.ui.get_voice_state() == "idle");
    assert!(model.get_text().contains("dictated text"), "{}", model.get_text());
    assert_eq!(window.ui.get_draft_text(), "");

    model.invoke_close(false);
    assert!(model.get_open() && model.get_question() == "discard", "edits are not lost silently");
    model.set_question("".into());
    model.invoke_remove_card(0);
    model.set_title("Fix the lexer".into());
    model.set_status(1);
    // An agent replies while the user edits.
    let entry = Entry { text: "Meanwhile".into(), ..Default::default() };
    let project = window.project.clone();
    window.controller.borrow_mut().change_issues(|store| store.reply(&project, 1, entry, true)).unwrap();
    window.bridge.refresh(&window.ui);
    assert_eq!(model.get_replies().row_count(), 2);
    assert_eq!(model.get_title(), "Fix the lexer");

    model.set_answer("The next one".into());
    model.invoke_send_answer();
    assert_eq!(model.get_problem(), "");
    assert!(model.get_open() && !model.get_waiting() && model.get_answer().is_empty());
    model.invoke_save();
    assert_eq!(model.get_problem(), "");
    assert!(!model.get_open());
    let saved = window.saved(1);
    assert_eq!((saved.issue.title.as_str(), saved.issue.status.as_str()), ("Fix the lexer", "In progress"));
    assert!(!saved.issue.waiting);
    assert!(!saved.text.contains("none.png") && saved.text.contains("dictated text"), "{}", saved.text);
    let answer = saved.entries.iter().find(|entry| entry.text == "The next one").unwrap();
    assert!(answer.author.is_none());

    model.invoke_new_issue();
    assert!(model.get_open() && model.get_number() == 0 && model.get_replies().row_count() == 0);
    model.set_title("Second".into());
    model.invoke_save();
    assert_eq!(window.saved(2).issue.title, "Second");
    model.invoke_open_issue(2);
    model.invoke_delete();
    assert!(!model.get_open());
    assert!(window.controller.borrow().issues().read(&project, 2).is_err());
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Tester", "-c", "user.email=tester@example.test"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_reply_opens_its_commit_in_file_diff_and_its_chat() {
    let window = Window::new();
    git(&window.project, &["init", "-q"]);
    for text in ["one", "two"] {
        fs::write(window.project.join("a.txt"), text).unwrap();
        git(&window.project, &["add", "."]);
        git(&window.project, &["commit", "-q", "-m", text]);
    }
    let commit = git(&window.project, &["rev-parse", "HEAD~1"]);
    window.issue("", Some(commit[..10].to_owned()));
    let model = window.model();
    model.invoke_open_issue(1);
    let reply = model.get_replies().row_data(0).unwrap();
    assert!(reply.diff);
    model.invoke_open_diff(reply.chat, reply.commit);
    assert!(!model.get_open());
    window.until("the commit in File Diff", || window.ui.get_right_tab() == 2);
    let panel = window.ui.global::<GitPanelModel>();
    assert_eq!(panel.get_diff_history_commit(), commit);

    let other = window.controller.borrow_mut().create_thread(AgentId::OpenCode, window.project.clone());
    window.controller.borrow_mut().select(other);
    window.bridge.refresh(&window.ui);
    model.invoke_open_issue(1);
    model.invoke_open_chat(window.chat.get() as i32);
    assert_eq!(window.controller.borrow().selection(), Some(window.chat));
}

#[test]
fn the_project_settings_have_the_switch_the_folder_and_folded_statuses() {
    let window = Window::new();
    let (model, settings) = (window.model(), window.ui.global::<ProjectSettingsModel>());
    settings.invoke_open_scope(window.project.to_str().unwrap().into());
    settings.invoke_select_tab(SETTINGS_TAB);
    assert_eq!(settings.get_error(), "");
    assert!(!model.get_enabled() && !model.get_statuses_open());
    let top = |label: &str| window.element(label).unwrap().absolute_position().y;
    let gap = top("Save the issues folder") - top("Show the Issues tab");
    assert!((20.0..80.0).contains(&gap), "the rows are close together: {gap}");
    let names = || model.get_board().iter().map(|status| status.name.to_string()).collect::<Vec<_>>();
    assert_eq!(names(), ["To do", "In progress", "Test", "Done", "Archive"]);

    model.invoke_enable(true);
    assert_eq!(settings.get_error(), "");
    assert!(model.get_enabled());
    window.bridge.refresh(&window.ui);
    assert!(model.get_available());
    model.invoke_set_folder("../out".into());
    assert!(settings.get_error().contains("inside the project"), "{}", settings.get_error());
    model.invoke_set_folder("tracker".into());
    assert_eq!(settings.get_error(), "");
    assert_eq!(model.get_folder(), "tracker");

    model.set_statuses_open(true);
    let mut first = model.get_board().row_data(0).unwrap();
    first.name = "Backlog".into();
    model.get_board().set_row_data(0, first);
    model.invoke_board_action("remove".into(), 2);
    model.invoke_board_action("up".into(), 1);
    assert!(model.get_statuses_edited());
    model.invoke_board_action("save".into(), 0);
    assert_eq!(settings.get_error(), "");
    assert_eq!(names(), ["In progress", "Backlog", "Done", "Archive"]);
    let controller = window.controller.borrow();
    let by_user = controller.issues().settings(&window.project).set_by_user;
    assert!(by_user.settings && by_user.board);
    assert!(window.project.join("tracker/board.json").is_file());
}

#[test]
fn attachment_previews_and_text_editing_work_in_all_three_inputs() {
    use akerflux::ui::{DraftSelection, Theme};
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    use i_slint_backend_testing::testing_backend::TestingWindow;
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::{BuiltInMouseCursor, TextInput};
    use i_slint_core::platform::Clipboard;
    use i_slint_core::window::WindowInner;
    use slint::LogicalPosition;
    use slint::platform::{Key, PointerEventButton};
    use std::any::Any;

    i_slint_core::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        renderer_name: Some("software".into()),
        mock_time: true,
        threading: false,
    }))).unwrap();
    let window = Window::with_backend();
    let ui = &window.ui;
    let model = window.model();
    let picture = window.project.join("red.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&picture).unwrap();
    let notes = window.project.join("notes.txt");
    fs::write(&notes, "attachment preview text").unwrap();
    let drop_data = || {
        let mut data = DataTransfer::default();
        data.set_file_paths([picture.clone(), notes.clone()]);
        data
    };
    let close_preview = || ui.invoke_attachment_preview_close();
    let check_preview = |kind: &str, editor: &str, target: &str| {
        assert!(ui.get_attachment_preview_open(), "{editor} {kind} {target}");
        assert_eq!(ui.get_attachment_preview_kind(), kind, "{editor} {target}");
        if kind == "file" {
            assert_eq!(ui.get_attachment_preview_text(), "attachment preview text");
        }
        close_preview();
    };
    let clipboard = WindowInner::from_pub(ui.window()).context().platform();
    let adapter = WindowInner::from_pub(ui.window()).window_adapter();
    let native = adapter.internal(i_slint_core::InternalToken).unwrap();
    let testing = (native as &dyn Any).downcast_ref::<TestingWindow>().unwrap();
    ui.show().unwrap();

    let mut link_colors = Vec::new();
    let mut check_editor = |label: &str, strip: &str, screenshot: &str, markers: [String; 2]| {
        let atomic = label == "Message input";
        let input = window.element(label).unwrap();
        let card_area = ElementHandle::find_by_element_id(ui, strip).next().unwrap();
        let text = input.accessible_value().unwrap().to_string();
        let links = input.query_descendants().match_id("AttachmentEditor::link-touch").find_all();
        assert_eq!(links.len(), 2, "{label}");
        let snapshot = ui.window().take_snapshot().unwrap();
        let accent = ui.global::<Theme>().get_accent().to_argb_u8();
        let scale = ui.window().scale_factor();
        if let Some(directory) = std::env::var_os("AKERFLUX_TEST_ATTACHMENT_SCREENSHOTS") {
            let directory = PathBuf::from(directory);
            fs::create_dir_all(&directory).unwrap();
            let frame = image::RgbaImage::from_raw(
                snapshot.width(), snapshot.height(), snapshot.as_bytes().to_vec(),
            ).unwrap();
            let origin = card_area.absolute_position();
            let size = card_area.size();
            let left = (origin.x * scale - 12.0).max(0.0) as u32;
            let top = (origin.y * scale - 12.0).max(0.0) as u32;
            let right = (((origin.x + size.width) * scale + 12.0) as u32).min(frame.width());
            let bottom = (((origin.y + size.height) * scale + 12.0) as u32).min(frame.height());
            image::imageops::crop_imm(&frame, left, top, right - left, bottom - top)
                .to_image()
                .save(directory.join(screenshot))
                .unwrap();
        }
        let button = PointerEventButton::Left;
        let move_pointer = |position| ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        let press = |position| ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        let release = |position| ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        let origin = input.absolute_position();
        move_pointer(LogicalPosition::new(origin.x + 2.0, origin.y + 4.0));
        assert_eq!(testing.mouse_cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Text), "{label}");

        for ((marker, link), kind) in markers.iter().zip(&links).zip(["image", "file"]) {
            let card = card_area.query_descendants()
                .match_accessible_label(format!("Preview {marker}")).find_first().unwrap();
            card.mock_single_click(button);
            check_preview(kind, label, "card");
            let origin = link.absolute_position();
            let size = link.size();
            assert!(size.width > 0.0 && size.height > 0.0, "{label} {kind} link stays mounted");
            let left = (origin.x * scale).ceil() as usize;
            let right = ((origin.x + size.width) * scale).floor() as usize;
            let top = (origin.y * scale).ceil() as usize;
            let bottom = ((origin.y + size.height - 2.0) * scale).floor() as usize;
            let pixels = snapshot.as_slice();
            let stride = snapshot.width() as usize;
            let nearest = (top..bottom).flat_map(|y| (left..right).map(move |x| {
                let pixel = pixels[y * stride + x];
                u16::from(pixel.r.abs_diff(accent.red))
                    + u16::from(pixel.g.abs_diff(accent.green))
                    + u16::from(pixel.b.abs_diff(accent.blue))
            })).min().unwrap_or(u16::MAX);
            link_colors.push((label.to_owned(), kind, nearest));
            let center = LogicalPosition::new(origin.x + size.width * 0.5, origin.y + size.height * 0.5);
            move_pointer(center);
            assert_eq!(testing.mouse_cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer), "{label} {kind}");
            link.mock_single_click(button);
            check_preview(kind, label, "link");
        }

        // Drag through part of a link. Chat selects the whole marker.
        let file_link = &links[1];
        let origin = file_link.absolute_position();
        let size = file_link.size();
        let y = origin.y + size.height * 0.5;
        let start = if atomic { origin.x - 3.0 } else { origin.x + size.width * 0.25 };
        let from = LogicalPosition::new(start, y);
        let to = LogicalPosition::new(origin.x + size.width * 0.70, y);
        move_pointer(from);
        press(from);
        move_pointer(to);
        release(to);
        assert!(!ui.get_attachment_preview_open(), "{label}");
        let control = |key: &str| {
            for (text, down) in [(Key::Control.into(), true), (key.into(), true), (key.into(), false), (Key::Control.into(), false)] {
                ui.window().dispatch_event(if down {
                    WindowEvent::KeyPressed { text }
                } else {
                    WindowEvent::KeyReleased { text }
                });
            }
        };
        control("c");
        let copied = clipboard.clipboard_text(Clipboard::DefaultClipboard).unwrap();
        let key = |text: slint::SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        if atomic {
            let marker = &markers[1];
            assert_eq!(copied.trim(), marker, "chat copies the whole marker");
            let editor_item = ItemRc::new_root(WindowInner::from_pub(ui.window()).component())
                .visit_descendants(|item| {
                    if item.downcast::<TextInput>().is_some()
                        && item.accessible_string_property(AccessibleStringProperty::Label).as_deref()
                            == Some(label)
                    {
                        std::ops::ControlFlow::Break(item.clone())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                })
                .unwrap();
            let editor = editor_item.downcast::<TextInput>().unwrap();
            let cursor = || editor.as_pin_ref().cursor_position_byte_offset();
            let start = text.find(marker).unwrap() as i32;
            let end = start + marker.len() as i32;

            editor.as_pin_ref().set_selection_offsets(&adapter, &editor_item, start, start);
            key(Key::RightArrow.into());
            assert_eq!(cursor(), end, "right skips the chat marker");
            key(Key::LeftArrow.into());
            assert_eq!(cursor(), start, "left skips the chat marker");
            key(Key::RightArrow.into());
            key(Key::Backspace.into());
            assert_eq!(input.accessible_value().unwrap(), &text[..start as usize]);
            assert_eq!(ui.get_draft_attachments().row_count(), 1);
            assert!(notes.exists(), "an attached user file stays on disk");
            control("z");
            assert_eq!(input.accessible_value().unwrap(), text);
            assert_eq!(ui.get_draft_attachments().row_count(), 2);

            editor.as_pin_ref().set_selection_offsets(&adapter, &editor_item, start, start);
            key(Key::Delete.into());
            assert_eq!(input.accessible_value().unwrap(), &text[..start as usize]);
            assert_eq!(ui.get_draft_attachments().row_count(), 1);
            control("z");
            assert_eq!(input.accessible_value().unwrap(), text);
        } else {
            let file_link = &text[akerflux::issues::file_links(&text)[1].range.clone()];
            assert!(!copied.is_empty() && copied.len() < file_link.len()
                && file_link.contains(copied.as_str()), "{label} copied {copied:?}");
            key(Key::LeftArrow.into());
            key("#".into());
            let changed = input.accessible_value().unwrap();
            assert_ne!(changed, text, "{label}");
            assert!(changed.starts_with("Review ") && changed.contains('#'), "{label} {changed:?}");
            control("z");
            assert_eq!(input.accessible_value().unwrap(), text, "{label}");
        }
        let links = input.query_descendants().match_id("AttachmentEditor::link-touch").find_all();
        assert_eq!(links.len(), 2, "{label} links return after undo");

        // Place the caret in ordinary prose next to the attachments.
        let origin = input.absolute_position();
        let before = LogicalPosition::new(origin.x + 1.0, origin.y + 4.0);
        move_pointer(before);
        press(before);
        release(before);
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: ">".into() });
        assert!(input.accessible_value().unwrap().starts_with(">Review "), "{label}");
    };

    ui.set_draft_text("Review".into());
    let offset = ui.get_draft_text().len() as i32;
    assert!(ui.invoke_drop_files(drop_data(), DraftSelection { anchor: offset, cursor: offset }) > 0);
    let chat_cards = ui.get_draft_attachments();
    assert!(chat_cards.row_data(0).unwrap().is_image);
    check_editor("Message input", "ChatPane::composer", "chat-draft.png", [
        chat_cards.row_data(0).unwrap().marker.to_string(),
        chat_cards.row_data(1).unwrap().marker.to_string(),
    ]);

    window.issue("Review", None);
    model.invoke_open_issue(1);
    assert!(model.invoke_drop_files(drop_data()));
    let cards = model.get_cards();
    check_editor("Issue description", "IssueDialog::description", "issue-description.png", [
        cards.row_data(0).unwrap().marker.to_string(),
        cards.row_data(1).unwrap().marker.to_string(),
    ]);

    model.set_answer("Review".into());
    model.set_answer_anchor(6);
    model.set_answer_cursor(6);
    assert!(model.invoke_drop_answer_files(drop_data()));
    let cards = model.get_answer_cards();
    check_editor("Issue reply", "IssueDialog::answer-composer", "issue-reply.png", [
        cards.row_data(0).unwrap().marker.to_string(),
        cards.row_data(1).unwrap().marker.to_string(),
    ]);

    assert!(link_colors.iter().all(|(_, _, nearest)| *nearest < 65),
        "link glyphs use the accent color: {link_colors:?}");
}
