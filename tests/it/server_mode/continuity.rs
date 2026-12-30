//! Exercise the window controller across actual socket and SSH connections.
mod panels;

use super::*;
use akerflux::app::{CommandReply, LinkEvent};
use akerflux::desktop_sync::Command as WindowCommand;
use akerflux::domain::{Message, MessageKind, Thread};
use std::cell::Cell;
use std::rc::Rc;

fn ssh_route(sshd: &Sshd, profile: &Path) -> Route {
    Route::Remote(ServerTarget {
        host: "aftest".into(),
        program: AKERFLUX.into(),
        profile: profile.display().to_string(),
        ssh: sshd.ssh(),
        wsl: false,
    })
}

fn local_window(profile: &Path) -> Controller {
    let profile = Profile::new(profile);
    let mut controller = window(Route::Local(profile.clone()));
    // The desktop gives voice the folders of this machine's profile.
    controller.set_voice_roots(profile.store_path().parent().unwrap());
    pump(&mut controller, "the server greeting", |c| c.remote_hello().is_some());
    controller
}

#[test]
fn the_last_deleted_chat_clears_the_selection() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let mut client = local_window(&profile);
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert_eq!(client.selection(), Some(id));
    assert!(client.delete(id));
    assert!(client.threads().is_empty());
    assert_eq!(client.selection(), None);
}

#[test]
fn two_windows_share_changes_but_keep_their_own_selection() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let mut first = local_window(&profile);
    let a = first.create_thread(AgentId::OpenCode, dir.path());
    let b = first.create_thread(AgentId::OpenCode, dir.path());
    assert!(first.select(a));
    let mut second = local_window(&profile);
    pump(&mut second, "both chats", |c| c.threads().len() == 2);
    assert!(second.select(b));
    assert!(second.rename(b, "Second"));
    pump(&mut first, "the other window's edit", |c| {
        c.thread(b).is_some_and(|t| t.title == "Second")
    });
    assert_eq!(first.selection(), Some(a));
    assert_eq!(second.selection(), Some(b));
    assert!(first.rename(a, "First"));
    pump(&mut second, "the first window's edit", |c| {
        c.thread(a).is_some_and(|t| t.title == "First")
    });
    assert_eq!(second.selection(), Some(b));
}

#[test]
fn a_window_resyncs_after_the_server_restarts() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let host = Host::start(&profile);
    let mut client = local_window(&profile);
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.rename(id, "before restart"));
    drop(host);
    pump(&mut client, "the lost socket", |c| c.remote_lost().is_some());

    let _host = Host::start(&profile);
    let mut writer = local_window(&profile);
    pump(&mut writer, "saved state", |c| {
        c.thread(id).is_some_and(|t| t.title == "before restart")
    });
    assert!(writer.rename(id, "during disconnect"));
    pump(&mut client, "a fresh snapshot", |c| {
        c.remote_lost().is_none() && c.thread(id).is_some_and(|t| t.title == "during disconnect")
    });
    assert_eq!(client.threads().len(), 1);
    assert!(client.rename(id, "after restart"));
    pump(&mut writer, "a write after reconnect", |c| {
        c.thread(id).is_some_and(|t| t.title == "after restart")
    });
}

fn seed_history(profile: &Path, workspace: &Path) -> (ThreadId, Vec<Message>) {
    let mut state = PersistedState::empty(UiSettings::default());
    let id = state.ids.thread();
    let mut thread = Thread::new(id, "Long", workspace, AgentId::OpenCode);
    for n in 0..40 {
        let text = format!("{n}: {}", "λ".repeat(128 * 1024));
        thread.messages.push(Message::new(state.ids.message(), None, MessageKind::Agent, text));
    }
    let messages = thread.messages.clone();
    state.selection = Some(id);
    state.threads.push(thread);
    Store::new(profile.join("state.json")).save(&state).unwrap();
    (id, messages)
}

struct HistoryLink {
    link: Link,
    first_batch: Rc<Cell<bool>>,
}

impl RemoteLink for HistoryLink {
    fn command(&mut self, command: &WindowCommand) -> (Vec<LinkEvent>, Result<CommandReply, String>) {
        self.link.command(command)
    }

    fn poll(&mut self, open: &[ThreadId]) -> Vec<LinkEvent> {
        let events = self.link.poll(open);
        if events.iter().any(|event| matches!(event, LinkEvent::Sync(reply) if reply.more)) {
            self.first_batch.set(true);
        }
        events
    }
}

fn check_history(route: Route, profile: &Path, id: ThreadId, messages: &[Message]) {
    let first_batch = Rc::new(Cell::new(false));
    let mut client = window_with_link(route, |link| Box::new(HistoryLink {
        link,
        first_batch: first_batch.clone(),
    }));
    pump(&mut client, "the chat summary", |c| c.thread(id).is_some());
    assert!(client.select(id));
    pump(&mut client, "the first chunk", |_| first_batch.get());
    let held = &client.thread(id).unwrap().messages;
    assert!(
        !held.is_empty() && held.len() < messages.len() && messages.ends_with(held),
        "the latest messages show first"
    );
    // Changing the metadata between chunks must preserve the part already read.
    assert!(client.rename(id, "Renamed during sync"));
    pump(&mut client, "the last chunk", |c| {
        c.thread(id).unwrap().messages.len() == messages.len()
    });
    // Distinguish a missing prefix on this connection from loss on the server.
    let mut reader = local_window(profile);
    pump(&mut reader, "the chat on a fresh connection", |c| c.thread(id).is_some());
    assert!(reader.select(id));
    pump(&mut reader, "an independent read of the history", |c| {
        c.thread(id).unwrap().messages.len() == messages.len()
    });
    assert!(reader.thread(id).unwrap().messages == messages);
    let chat = client.thread(id).unwrap();
    assert_eq!(chat.title, "Renamed during sync");
    assert_eq!(chat.messages.len(), messages.len());
    assert!(chat.messages == messages, "the ordered history should match byte for byte");
}

#[test]
fn renaming_a_chat_during_a_long_sync_preserves_every_message() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let (id, messages) = seed_history(&profile, dir.path());
    let _host = Host::start(&profile);
    check_history(Route::Local(Profile::new(&profile)), &profile, id, &messages);
}

#[test]
fn a_long_transcript_survives_an_edit_over_ssh() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let (id, messages) = seed_history(&profile, dir.path());
    let _host = Host::start(&profile);
    check_history(ssh_route(&sshd, &profile), &profile, id, &messages);
}

#[test]
fn a_pending_adapter_question_outlives_the_ssh_window() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    save_fixture_agent(&profile, "--mode permission-plan".into());
    let _host = Host::start(&profile);
    let route = ssh_route(&sshd, &profile);
    let mut client = window(route.clone());
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.send(id, "request permission"));
    pump(&mut client, "the prompt", |c| c.permission_for(id).is_some());
    let prompt = client.permission_for(id).unwrap();
    drop(client);

    let mut next = window(route);
    pump(&mut next, "the pending question", |c| c.permission_for(id).is_some());
    assert_eq!(next.permission_for(id).unwrap().id, prompt.id);
    assert!(next.resolve_permission(prompt.id, Some(1)));
    assert!(!next.resolve_permission(prompt.id, Some(0)));
    pump(&mut next, "the only answer", |c| {
        c.permission_for(id).is_none() && has_text(c, id, "permission:selected:reject-once")
    });
}

#[test]
fn the_same_window_recovers_from_a_broken_ssh_connection_mid_turn() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let release = dir.path().join("release");
    save_fixture_agent(
        &profile,
        format!("--mode prompt-marker --prompt-release-file {}", release.display()),
    );
    let _host = Host::start(&profile);
    let mut route = ssh_route(&sshd, &profile);
    let Route::Remote(target) = &mut route else { unreachable!() };
    let socket = dir.path().join("connection");
    target.ssh.extend(["-M".into(), "-S".into(), socket.display().to_string()]);
    let mut client = window(route);
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.send(id, "before"));
    pump(&mut client, "the running turn", |c| c.thread_state(id) == "running");
    assert!(client.send(id, "queued"));
    assert_eq!(client.thread(id).unwrap().queue.len(), 1);
    // End just this test's SSH transport, without dropping the window or the server.
    let status = Command::new("ssh")
        .arg("-F").arg(&sshd.config)
        .arg("-S").arg(socket)
        .args(["-O", "exit", "aftest"])
        .status().unwrap();
    assert!(status.success());
    pump(&mut client, "the lost SSH link", |c| c.remote_lost().is_some());
    std::fs::write(&release, "go").unwrap();
    let mut other = local_window(&profile);
    pump(&mut other, "the queue draining with SSH down", |c| {
        has_text(c, id, "slow-reply:queued") && c.thread_state(id) == "idle"
    });
    pump(&mut client, "automatic SSH recovery", |c| {
        c.remote_lost().is_none() && has_text(c, id, "slow-reply:queued")
    });
    assert!(has_text(&client, id, "slow-reply:before"));
    assert!(client.thread(id).unwrap().queue.is_empty());
    // Both windows reach the server's history; one may still be a sync behind.
    wait("the same history in both windows", || {
        client.poll();
        other.poll();
        client.thread(id).unwrap().messages == other.thread(id).unwrap().messages
    });
    let mut independent = local_window(&profile);
    pump(&mut independent, "chat metadata", |c| c.thread(id).is_some());
    assert!(independent.select(id));
    pump(&mut independent, "the full history from a third connection", |c| {
        c.thread(id).is_some_and(|t| t.messages.len() >= 4)
    });
    let messages = &independent.thread(id).unwrap().messages;
    assert_eq!(
        messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        ["before", "slow-reply:before", "queued", "slow-reply:queued"]
    );
    assert_eq!(&client.thread(id).unwrap().messages, messages);
    assert!(client.rename(id, "reconnected"));
    pump(&mut other, "a write through the new SSH link", |c| {
        c.thread(id).unwrap().title == "reconnected"
    });
}

#[test]
fn the_window_can_access_its_local_voice_models_and_key_directory() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let client = local_window(&profile);
    let roots = client.voice_roots().owned();
    assert_eq!(roots.voice, Some(profile.join("managed/voice")));
    assert_eq!(roots.keys, Some(profile.join("voice-keys")));
}

#[test]
fn an_uninterrupted_long_transcript_round_trips() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let (id, messages) = seed_history(&profile, dir.path());
    let _host = Host::start(&profile);
    let mut client = local_window(&profile);
    pump(&mut client, "the chat summary", |c| c.thread(id).is_some());
    assert!(client.select(id));
    pump(&mut client, "all history chunks", |c| {
        c.thread(id).unwrap().messages.len() == messages.len()
    });
    assert!(client.thread(id).unwrap().messages == messages);
}

#[test]
fn a_preference_change_reaches_an_open_window() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let mut client = local_window(&profile);
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    let (code, response) = owner_call(&profile, "preferences.set", json!({
        "preferences": {"theme": "daylight"}
    }));
    assert_eq!(code, Some(0), "{response}");
    // A later rename is an observable barrier for preceding changes.
    let mut writer = local_window(&profile);
    assert!(writer.rename(id, "after preferences"));
    pump(&mut client, "an edit after the settings change", |c| {
        c.thread(id).unwrap().title == "after preferences"
    });
    assert_eq!(client.ui_settings().theme, "daylight");
}

#[test]
fn closing_the_diff_in_one_window_keeps_it_open_in_another() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(&project).status().unwrap().success());
    std::fs::write(project.join("example.txt"), "a change").unwrap();
    let _host = Host::start(&profile);
    let mut first = window(ssh_route(&sshd, &profile));
    let thread = first.create_thread(AgentId::OpenCode, &project);
    assert!(first.select(thread));
    first.show_diff(Some(thread));
    pump(&mut first, "the diff over SSH", |c| {
        c.diff_snapshot(thread).is_some_and(|s| !s.loading && !s.files.is_empty() && !s.summary_only)
    });
    let mut second = local_window(&profile);
    second.show_diff(None);
    assert!(second.rename(thread, "closed in the second window"));
    pump(&mut first, "the edit after closing the diff", |c| {
        c.thread(thread).unwrap().title == "closed in the second window"
    });
    assert_eq!(first.shown_diff(), Some(thread));
    assert!(!first.diff_snapshot(thread).unwrap().summary_only);
}

#[test]
fn a_background_script_finishes_with_no_window_and_reports_its_result() {
    use akerflux::app::RemoteLink;
    use akerflux::desktop_sync::Command as Action;
    use akerflux::scripts::{ScriptScope, ScriptStore};

    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let entry = ScriptStore::new(&profile)
        .add(
            &ScriptScope::Global,
            "background",
            "",
            "timeout 30 sh -c 'while [ ! -f release ]; do sleep 0.05; done' && printf finished; exit 7",
            false,
        )
        .unwrap();
    let _host = Host::start(&profile);
    let route = ssh_route(&sshd, &profile);
    let mut link = Link::new(route.clone());
    link.connect().unwrap();
    let request = Action::RunScript { workspace: project.clone(), entry, values: Default::default() };
    let reply = link.command(&request).1.unwrap().result.unwrap();
    let log: PathBuf = serde_json::from_value(reply).unwrap();
    drop(link);

    std::fs::write(project.join("release"), "go").unwrap();
    wait("script output without a window", || {
        std::fs::read_to_string(&log).is_ok_and(|text| text.contains("finished"))
    });
    let mut next = Link::new(route);
    next.connect().unwrap();
    wait("the failure in a new window", || {
        next.poll(&[]).iter().any(|event| matches!(event,
            akerflux::app::LinkEvent::Sync(sync)
                if sync.scripts.as_ref().is_some_and(|s| s.failures.iter().any(|id| log.ends_with(id)))
        ))
    });
}

#[test]
fn an_ssh_window_pages_and_imports_a_session_on_the_server() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    save_fixture_agent(&profile, format!("--mode list-pages --list-cwd {}", project.display()));
    let _host = Host::start(&profile);
    let mut client = window(ssh_route(&sshd, &profile));
    assert!(client.start_import_in(AgentId::OpenCode, Some(project.clone())));
    pump(&mut client, "the first page of sessions", |c| {
        let listing = c.import_state();
        listing.status() == "ready" && listing.next_cursor.is_some() && listing.sessions.len() == 2
    });
    assert!(client.import_more());
    pump(&mut client, "a second page with the duplicate removed", |c| {
        let listing = c.import_state();
        listing.next_cursor.is_none() && listing.sessions.len() == 3
    });
    let id = client.select_import(2).unwrap();
    let mut reader = local_window(&profile);
    pump(&mut reader, "the imported chat in another window", |c| c.thread(id).is_some());
    let imported = reader.thread(id).unwrap();
    assert_eq!(imported.workspace, project);
    assert_eq!(imported.current_segment().unwrap().session_id.as_deref(), Some("list-c"));
}

#[test]
fn profile_skill_changes_sync_in_both_directions_over_ssh() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let mut local = local_window(&profile);
    let mut remote = window(ssh_route(&sshd, &profile));
    let name = "release-checks";
    remote.skill_add(name, "Check a release", "first", true).unwrap();
    pump(&mut local, "the new profile skill", |c| {
        c.skills().skill(name).is_some_and(|s| s.body == "first" && s.enabled)
    });
    local.skill_edit(name, None, None, Some("edited")).unwrap();
    local.skill_set_enabled(name, false).unwrap();
    pump(&mut remote, "the edited profile skill", |c| {
        c.skills().skill(name).is_some_and(|s| s.body == "edited" && !s.enabled)
    });
    remote.skill_remove(name).unwrap();
    pump(&mut local, "removal of the profile skill", |c| c.skills().skill(name).is_none());
}

#[test]
fn moving_an_issue_wakes_the_assigned_chat_without_any_window() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    save_fixture_agent(&profile, "--mode slow-turn".into());
    let _host = Host::start(&profile);
    let route = ssh_route(&sshd, &profile);
    let mut client = window(route.clone());
    let id = client.create_thread(AgentId::OpenCode, &project);
    drop(client);

    let (code, response) = owner_call(&profile, "issues.create", json!({
        "workspace": project, "title": "Check the build"
    }));
    assert_eq!(code, Some(0), "{response}");
    let (code, response) = owner_call(&profile, "issues.move", json!({
        "workspace": project, "issue": 1, "chat": id.get(), "status": "In progress"
    }));
    assert_eq!(code, Some(0), "{response}");
    wait("an agent response to the issue change with no window", || {
        let (_, value) = owner_call(&profile, "threads.read", json!({"thread": id.get()}));
        value["state"] == "idle" && value.to_string().contains("slow-reply:")
    });
    let mut reopened = window(route);
    pump(&mut reopened, "the issue update after reconnect", |c| {
        has_text(c, id, "Check the build") && has_text(c, id, "slow-reply:")
    });
}
