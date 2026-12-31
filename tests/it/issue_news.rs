//! The user replies in an issue or moves it, and the chat that works on it is
//! woken.

use crate::agent_tooling::Setup;
use crate::issues::Window;
use akerflux::app::Controller;
use akerflux::domain::ThreadId;
use serde_json::json;

const START: &str = "[Akerflux] The user changed an issue:\n";

/// What a chat was told about issues, without the first line.
fn news(controller: &Controller, chat: u64) -> Vec<String> {
    let chat = controller.thread(ThreadId::new(chat)).unwrap();
    let texts = chat.messages.iter().filter(|message| message.host);
    texts.filter_map(|message| message.text.strip_prefix(START)).map(Into::into).collect()
}

#[track_caller]
fn next(setup: &mut Setup, chat: u64, count: usize) -> String {
    setup.until("the news", |setup| news(&setup.controller, chat).len() == count);
    news(&setup.controller, chat).pop().unwrap()
}

#[test]
fn the_chat_that_works_on_an_issue_hears_the_user() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let child = setup.child(lead, "Developer");
    let of_user = |setup: &mut Setup, method: &'static str, issue: u64, more: serde_json::Value| {
        let mut params = json!({ "workspace": setup.project, "issue": issue });
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        setup.owner(method, params);
    };
    setup.af(lead, &["issue", "new", "Fix the parser"]).ok();
    setup.af(lead, &["issue", "new", "Untouched"]).ok();
    // No agent has touched the issues yet.
    of_user(&mut setup, "issues.reply", 2, json!({ "text": "Anybody?" }));

    // What agents do wakes nobody.
    setup.af(lead, &["issue", "move", "1", "In progress", "--chat", &child.to_string()]).ok();
    setup.af(child, &["issue", "reply", "1", "Started"]).ok();
    // Neither do the words of the issue.
    of_user(&mut setup, "issues.edit", 1, json!({ "title": "Fix the lexer" }));
    of_user(&mut setup, "issues.reply", 1, json!({ "text": "Also the tabs.\n\nAnd spaces." }));
    let told = next(&mut setup, child, 1);
    let reply = "- Issue 1 \"Fix the lexer\": replied\n  > Also the tabs.\n  >\n  > And spaces.\n`af issue read";
    assert!(told.starts_with(reply), "{told}");
    assert!(news(&setup.controller, lead).is_empty());

    // An answer goes to the chat that asked.
    setup.af(lead, &["issue", "reply", "1", "--ask", "Which release?"]).ok();
    setup.af(child, &["issue", "reply", "1", "The patch is ready"]).ok();
    assert!(setup.controller.issues().read(&project, 1).unwrap().issue.waiting);
    // It was stopped and holds an update about its subagent, which goes first.
    setup.controller.stop(ThreadId::new(lead));
    setup.af(lead, &["send", &child.to_string(), "Check the docs"]).ok();
    let held = |setup: &Setup| setup.controller.thread(ThreadId::new(lead)).unwrap().queue.len();
    setup.until("the held update", |setup| held(setup) > 0);
    of_user(&mut setup, "issues.reply", 1, json!({ "text": "The next one" }));
    assert!(next(&mut setup, lead, 1).contains("  > The next one\n"));
    assert!(!setup.controller.issues().read(&project, 1).unwrap().issue.waiting);
    assert_eq!(held(&setup), 0);

    let board = json!({ "statuses": [{ "name": "To do" }, { "name": "In progress" },
        { "name": "Test", "rule": "Run all tests" }], "categories": [] });
    setup.owner("issues.set_board", json!({ "workspace": project, "board": board }));
    of_user(&mut setup, "issues.move", 1, json!({ "status": "Test" }));
    let told = next(&mut setup, child, 2);
    let moved = "- Issue 1 \"Fix the lexer\": moved from In progress to Test\n  Rule of Test: Run all tests\n";
    assert!(told.starts_with(moved), "{told}");
    of_user(&mut setup, "issues.move", 1, json!({ "status": "Test" }));

    // The user can give the issue to another chat with the same move.
    let other = setup.chat(&project);
    of_user(&mut setup, "issues.move", 1, json!({ "status": "In progress", "chat": other }));
    next(&mut setup, other, 1);

    // A deleted chat hands over to the one before it.
    for gone in [other, child] {
        setup.owner("threads.delete", json!({ "thread": gone }));
    }
    of_user(&mut setup, "issues.reply", 1, json!({ "text": "x".repeat(3000) }));
    let told = next(&mut setup, lead, 2);
    assert!(told.contains("\n  The reply goes on, read the issue.\n") && told.len() < 2300, "{told}");
}

#[test]
fn a_chat_subscribes_to_its_project_across_restart_and_can_drop_pending_news() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let subscriber = setup.chat(&project);
    let writer = setup.chat(&project);
    let other_project = project.join("docs");
    let other = setup.chat(&other_project);
    let chat = ThreadId::new(subscriber);
    let updates = |setup: &Setup| {
        setup.controller.thread(chat).unwrap().messages.iter()
            .filter(|message| message.host && message.text.starts_with("[Akerflux] Project issues changed:\n"))
            .map(|message| message.text.clone())
            .collect::<Vec<_>>()
    };
    setup.af(writer, &["issue", "new", "Before subscribing"]).ok();
    assert_eq!(setup.af(subscriber, &["issue", "subscribe"]).ok(), "Subscribed to issue changes\n");
    setup.controller.stop(chat);
    setup.af(subscriber, &["issue", "new", "Own issue"]).ok();
    setup.af(subscriber, &["issue", "rename", "2", "Own draft"]).ok();
    setup.af(subscriber, &["issue", "move", "2", "In progress"]).ok();
    setup.af(subscriber, &["issue", "reply", "2", "Own reply"]).ok();
    setup.af(other, &["issue", "new", "Other project"]).ok();
    setup.af(writer, &["issue", "new", "Peer issue"]).ok();
    setup.af(writer, &["issue", "rename", "3", "Peer draft"]).ok();
    setup.af(writer, &["issue", "move", "3", "In progress"]).ok();
    setup.af(writer, &["issue", "reply", "3", "Peer reply"]).ok();
    setup.af(subscriber, &["issue", "subscribe"]).ok();
    setup.owner("issues.create", json!({ "workspace": project, "title": "User issue" }));
    assert!(updates(&setup).is_empty());

    setup.restart();
    setup.owner("issues.edit", json!({ "workspace": project, "issue": 4, "text": "Updated" }));
    setup.owner("issues.reply", json!({ "workspace": project, "issue": 4, "chat": subscriber, "text": "User reply" }));
    setup.until("the batched issue update", |setup| updates(setup).len() == 1);
    let all = updates(&setup);
    let update = &all[0];
    let expected = [
        format!("Issue 3 \"Peer issue\": created (chat #{writer})"),
        format!("Issue 3 \"Peer draft\": renamed from \"Peer issue\" (chat #{writer})"),
        format!("Issue 3 \"Peer draft\": moved from To do to In progress (chat #{writer})"),
        format!("Issue 3 \"Peer draft\": replied (chat #{writer})"),
        "Issue 4 \"User issue\": created (user)".into(),
        "Issue 4 \"User issue\": changed the description (user)".into(),
        "Issue 4 \"User issue\": replied (user)".into(),
    ];
    let lines = update.lines().filter_map(|line| line.strip_prefix("- ")).collect::<Vec<_>>();
    assert_eq!(lines, expected);
    assert!(update.contains("  > Peer reply\n") && update.contains("  > User reply\n"), "{update}");
    assert!(news(&setup.controller, subscriber).is_empty(), "the directed reply was already included");

    setup.until("the subscriber to finish", |setup| setup.controller.thread_state(chat) == "idle");
    setup.controller.stop(chat);
    setup.owner("issues.create", json!({ "workspace": project, "title": "Drop this update" }));
    assert_eq!(setup.af(subscriber, &["issue", "unsubscribe"]).ok(), "Unsubscribed from issue changes\n");
    setup.restart();
    setup.owner("issues.create", json!({ "workspace": project, "title": "After unsubscribing" }));
    assert!(setup.controller.send(chat, "Resume"));
    setup.until("the resumed chat to finish", |setup| setup.controller.thread_state(chat) == "idle");
    assert_eq!(updates(&setup), all);
}

#[test]
fn the_issue_description_grows_by_forty_percent_when_the_dialog_has_room() {
    use i_slint_backend_testing::ElementHandle;
    use slint::ComponentHandle;

    let window = Window::new();
    window.issue("A short description", None);
    window.model().invoke_open_issue(1);
    let measure = |height| {
        window.ui.window().set_size(slint::LogicalSize::new(960.0, height));
        let description = ElementHandle::find_by_element_id(&window.ui, "IssueDialog::description")
            .next()
            .expect("description field");
        let save = window.element("Save issue").or_else(|| window.element("Save")).unwrap();
        assert!(save.absolute_position().y + save.size().height <= height);
        description.size().height
    };
    let compact = measure(460.0);
    let ample = measure(1000.0);
    assert!((ample - compact * 1.4).abs() <= 1.0, "{compact} px to {ample} px");
}

#[test]
fn a_long_issue_description_stops_at_the_visible_height() {
    use i_slint_backend_testing::ElementHandle;
    use slint::{ComponentHandle, DataTransfer};

    let window = Window::new();
    window.issue("An earlier issue", None);
    let model = window.model();
    let notes = window.project.join("notes.txt");
    std::fs::write(&notes, "notes").unwrap();
    let text = "A line of a long description.\n".repeat(60);
    let bottom = |element: &ElementHandle| element.absolute_position().y + element.size().height;
    let find = |id| ElementHandle::find_by_element_id(&window.ui, id).next().expect(id);
    for number in [0, 1] {
        if number == 0 {
            model.invoke_new_issue();
        } else {
            model.invoke_open_issue(number);
        }
        model.set_text(text.as_str().into());
        for attached in [false, true] {
            if attached {
                let mut data = DataTransfer::default();
                data.set_file_paths([notes.clone()]);
                assert!(model.invoke_drop_files(data));
            }
            // The reply box of an existing issue leaves too little in the smallest window.
            let smallest = if number == 0 { 560.0 } else { 700.0 };
            for height in [smallest, 1000.0] {
                window.ui.window().set_size(slint::LogicalSize::new(960.0, height));
                let case = format!("issue {number}, attached {attached}, window {height}");
                let visible = bottom(&find("IssueDialog::details-scroll")) + 0.5;
                let description = bottom(&find("IssueDialog::description"));
                assert!(description <= visible, "{case}: the field ends at {description} of {visible}");
                let attach = bottom(&window.element("Attach files to the issue").unwrap());
                assert!(attach <= visible, "{case}: the attach button ends at {attach} of {visible}");
                if number == 0 {
                    let add = bottom(&window.element("Add an executor").unwrap());
                    assert!(add <= visible, "{case}: Executors end below {add} of {visible}");
                }
            }
        }
        model.invoke_close(true);
    }
}

#[test]
fn the_dictation_shortcut_writes_in_the_open_issue() {
    let window = Window::new();
    window.issue("A short description", None);
    window.model().invoke_open_issue(1);
    window.bridge.set_voice_test_input(vec![0.2; 48_000], 48_000, 2, "voice shortcut");
    window.ui.invoke_voice_shortcut();
    assert_eq!(window.ui.get_voice_state(), "recording");
    window.model().invoke_voice_toggle();
    window.until("the transcript", || window.ui.get_voice_state() == "idle");
    assert!(window.model().get_text().contains("voice shortcut"));
    assert!(window.ui.get_draft_text().is_empty());
}

#[test]
fn the_reply_draft_previews_and_saves_files_and_keeps_dictation_in_the_reply() {
    use slint::{DataTransfer, Model};
    use std::fs;

    let window = Window::new();
    window.issue("Original description", None);
    let model = window.model();
    model.invoke_open_issue(1);
    let picture = window.project.join("reply.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 100, 255, 255])).save(&picture).unwrap();
    let notes = window.project.join("notes.txt");
    fs::write(&notes, "The review notes").unwrap();
    let mut drop = DataTransfer::default();
    drop.set_file_paths([picture, notes]);
    model.set_answer_focused(true);
    assert!(window.ui.invoke_receive_file_drop(drop));
    assert_eq!(model.get_cards().row_count(), 0);
    assert_eq!(model.get_answer_cards().row_count(), 2);
    assert!(model.get_answer_cards().row_data(0).unwrap().is_image);
    model.invoke_preview_answer_card(1);
    assert_eq!(window.ui.get_attachment_preview_text(), "The review notes");
    window.ui.set_attachment_preview_open(false);

    window.bridge.set_voice_test_input(vec![0.2; 48_000], 48_000, 2, "reply voice");
    model.set_answer_focused(true);
    window.ui.invoke_voice_shortcut();
    assert_eq!(window.ui.get_voice_state(), "recording");
    model.invoke_answer_voice_toggle();
    window.until("reply dictation", || window.ui.get_voice_state() == "idle");
    assert!(model.get_answer().contains("reply voice"));
    assert_eq!(model.get_text(), "Original description");
    assert!(window.ui.get_draft_text().is_empty());

    model.invoke_send_answer();
    assert_eq!(model.get_problem(), "");
    assert_eq!(model.get_answer_cards().row_count(), 0);
    let details = window.saved(1);
    let reply = details.entries.last().unwrap();
    let links = akerflux::issues::file_links(&reply.text);
    assert_eq!(links.len(), 2);
    assert!(details.folder.join(&links[0].path).is_file());
    assert_eq!(fs::read_to_string(details.folder.join(&links[1].path)).unwrap(), "The review notes");
}

#[test]
fn an_agent_reading_a_reply_gets_its_attachment_path() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    setup.af(lead, &["issue", "new", "Files in replies"]).ok();
    let folder = setup.controller.issues().read(&project, 1).unwrap().folder;
    std::fs::create_dir(folder.join("files")).unwrap();
    let file = folder.join("files/reply-1-notes.txt");
    std::fs::write(&file, "Notes for the agent").unwrap();
    setup.owner("issues.reply", json!({
        "workspace": project,
        "issue": 1,
        "text": "See [notes](files/reply-1-notes.txt)."
    }));
    let read = setup.af(lead, &["issue", "read", "1"]).ok();
    assert!(read.contains(&format!("File: {}", file.display())), "{read}");
}

#[test]
fn the_dialog_names_the_chat_and_a_busy_one_hears_everything_at_once() {
    let window = Window::new();
    let model = window.model();
    window.issue("The text", None);
    let chat = window.chat;
    let told = || news(&window.controller.borrow(), chat.get());
    let state = || window.controller.borrow().thread_state(chat);
    window.controller.borrow_mut().send(chat, "cancel me");
    window.until("the turn", || state() == "running");

    model.invoke_open_issue(1);
    let wakes = format!("Wakes #{} “", chat.get());
    assert!(model.get_worker().starts_with(&wakes), "{}", model.get_worker());
    assert!(window.element("Send the answer").is_some());
    model.set_answer("The next one".into());
    model.invoke_send_answer();
    assert_eq!(model.get_problem(), "");
    assert!(window.element("Send the reply").is_some(), "the user can reply without a question");

    // Saving also sends what is typed.
    model.set_answer("And hurry".into());
    model.set_status(1);
    model.invoke_close(false);
    assert!(model.get_open(), "a typed reply is not lost silently");
    model.set_question("".into());
    model.invoke_save();
    assert_eq!(model.get_problem(), "");
    assert!(!model.get_open());
    assert_eq!(window.saved(1).entries.last().unwrap().text, "And hurry");
    window.bridge.pump(&window.ui);
    assert!(told().is_empty(), "the chat is busy");

    // The stop holds, and the next words of the user end it.
    assert!(window.controller.borrow_mut().stop(chat));
    window.until("the stop", || state() == "idle");
    window.bridge.pump(&window.ui);
    assert!(told().is_empty(), "what the user did before does not undo the stop");
    model.invoke_open_issue(1);
    model.set_answer("Go on".into());
    model.invoke_send_answer();
    model.invoke_close(false);
    assert!(!model.get_open());
    window.until("the news", || !told().is_empty());
    let all = told();
    assert_eq!(all.len(), 1);
    let lines = all[0].lines().filter(|line| line.starts_with("- ")).collect::<Vec<_>>();
    let title = "- Issue 1 \"Fix the parser\": ";
    let expected = ["replied", "moved from To do to In progress", "replied", "replied"].map(|what| format!("{title}{what}"));
    assert_eq!(lines, expected);

    model.invoke_new_issue();
    model.set_title("Second".into());
    model.invoke_save();
    model.invoke_open_issue(2);
    assert_eq!(model.get_worker(), "No chat works on this issue yet.");
}
