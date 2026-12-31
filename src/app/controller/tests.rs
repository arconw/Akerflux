use super::prompt::attachment_blocks;
use super::*;
use crate::store::DEFAULT_MAX_SUBAGENTS;

#[test]
fn named_connectors_share_the_host_context_without_sharing_grants() {
    use crate::agents::ConnectorTemplate;

    let mut controller = Controller::load(None, Arc::new(agents::launch_for));
    let private = controller
        .create_connector(ConnectorTemplate::ClaudeCode, "Private".into())
        .unwrap();
    let teams = controller
        .create_connector(ConnectorTemplate::ClaudeCode, "Teams".into())
        .unwrap();
    controller.set_default_agent_launch_env(vec![("AKERFLUX_CALLER".into(), "agent".into())]);
    controller.set_agent_launch_env(
        AgentId::ClaudeCode,
        vec![("AKERFLUX_GRANT".into(), "original".into())],
    );
    controller.set_agent_launch_env(private, vec![("AKERFLUX_GRANT".into(), "private".into())]);

    let context = |agent| {
        controller
            .agent_launch_env(agent)
            .collect::<HashMap<_, _>>()
    };
    assert_eq!(
        context(teams),
        HashMap::from([(OsString::from("AKERFLUX_CALLER"), OsString::from("agent"))])
    );
    assert_eq!(
        context(private).get(std::ffi::OsStr::new("AKERFLUX_GRANT")),
        Some(&OsString::from("private"))
    );
}

#[test]
fn attachments_expand_in_marker_order() {
    let payload = "Full pasted text\n".repeat(300);
    let attachments = [
        Attachment {
            marker: "[image 1]".into(),
            content: AttachmentContent::Image(Screenshot::from_base64("image-data".into())),
        },
        Attachment {
            marker: "[long text 2]".into(),
            content: AttachmentContent::Text(payload.as_str().into()),
        },
    ];
    let blocks = attachment_blocks("First [long text 2] then [image 1].", &attachments);
    assert!(matches!(
        &blocks[..],
        [ContentBlock::Text(first), ContentBlock::Image(image), ContentBlock::Text(tail)]
            if first.text == format!("First {payload} then [image 1]")
                && image.data == "image-data" && tail.text == "."
    ));
}

#[test]
fn polling_leaves_large_worker_bursts_for_the_next_tick() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    for _ in 0..MAX_WORKER_EVENTS_PER_POLL * 2 {
        controller
            .events_tx
            .send(WorkerEvent {
                worker: 1,
                segment: SegmentId::new(1),
                generation: 1,
                kind: WorkerEventKind::Notice {
                    message: String::new(),
                },
            })
            .expect("enqueue worker event");
    }

    assert!(!controller.poll());
    let remaining = controller.events_rx.try_iter().count();
    assert!((MAX_WORKER_EVENTS_PER_POLL..MAX_WORKER_EVENTS_PER_POLL * 2).contains(&remaining));
}

#[test]
fn background_save_keeps_newer_changes_dirty_until_they_are_written() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
    std::fs::create_dir_all(&root).expect("test scratch root");
    let dir = tempfile::tempdir_in(root).expect("autosave scratch");
    let store = Store::new(dir.path().join("state.json"));
    let mut controller = Controller::load(
        Some(store.clone()),
        Arc::new(|_| Err(LaunchError::MissingCommand)),
    );
    let thread = controller.create_thread(AgentId::OpenCode, dir.path());
    controller.autosave().expect("start background save");
    assert!(controller.rename(thread, "Newer title"));
    assert!(
        controller
            .finish_background_save()
            .expect("complete first write")
    );
    assert!(controller.dirty());
    assert_eq!(
        store.load().expect("saved snapshot").threads[0].title,
        Thread::DEFAULT_TITLE
    );
    assert!(controller.save().expect("complete final write"));
    assert!(!controller.dirty());
    assert_eq!(
        store.load().expect("final snapshot").threads[0].title,
        "Newer title"
    );
}

#[test]
fn managed_sign_in_errors_use_the_selected_absolute_command() {
    let error = acp::Error::Rpc {
        method: "session/new".into(),
        error: Box::new(RpcError::new(-32000, "authentication required")),
    };
    let managed = session_setup_error(
        AgentId::Codex,
        &error,
        &[],
        Some(Path::new(
            "/profile/managed/agents/codex/2.12.1/runtime/bin/node",
        )),
    );
    assert!(
        managed.contains(
            "/profile/managed/agents/codex/2.12.1/node_modules/@openai/codex/bin/codex.js login"
        ),
        "{managed}"
    );
    let custom = session_setup_error(AgentId::OpenCode, &error, &[], Some(Path::new("opencode")));
    assert!(custom.contains("opencode auth login"), "{custom}");
}

#[test]
fn shutdown_joins_managed_workers() {
    let launch: LaunchProvider = Arc::new(|_| Err(LaunchError::MissingCommand));
    let mut controller = Controller::load(None, launch);
    let (release_tx, release_rx) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let finished_for_worker = Arc::clone(&finished);
    let join = thread::spawn(move || {
        let _ = release_rx.recv();
        finished_for_worker.store(true, Ordering::SeqCst);
    });
    controller.managed_jobs.insert(
        AgentId::Codex,
        ManagedJob {
            job: 1,
            cancel: Arc::new(AtomicBool::new(false)),
            status: ManagedStatus::idle(AgentId::Codex),
            join: Some(join),
            replaces: None,
        },
    );
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        let _ = release_tx.send(());
    });
    let started = Instant::now();
    controller.shutdown();
    let elapsed = started.elapsed();
    releaser.join().expect("release thread");
    assert!(
        elapsed >= Duration::from_millis(200),
        "shutdown returned before the managed worker stopped"
    );
    assert!(finished.load(Ordering::SeqCst));
    assert!(controller.managed_jobs.is_empty());
}

#[test]
fn default_subagent_limit_is_ten() {
    let mut state = PersistedState::empty(UiSettings::default());
    state.agents = AgentSettings {
        agents: vec![AgentSetting {
            id: AgentId::OpenCode.as_str().into_owned(),
            enabled: true,
            command: "opencode".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let launch: LaunchProvider = Arc::new(|_| Err(LaunchError::MissingCommand));
    let mut controller = Controller::new(None, state, None, launch);
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
    let parent = controller.create_thread(AgentId::OpenCode, workspace);
    for index in 0..DEFAULT_MAX_SUBAGENTS {
        controller
            .create_subagent(
                parent,
                AgentId::OpenCode,
                &format!("Child {index}"),
                None,
                None,
            )
            .expect("child below the limit");
    }
    let error = controller
        .create_subagent(parent, AgentId::OpenCode, "Overflow", None, None)
        .expect_err("the default limit must refuse an eleventh child");
    assert_eq!(
        error,
        "This chat already has 10 subagents (limit 10). Delete finished subagents with `af rm ID` before creating more."
    );
}

/// Scratch store whose parent directory a test can swap for a file to make the
/// next commit fail, then restore.
fn peer_scratch() -> (tempfile::TempDir, Store, std::path::PathBuf) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
    std::fs::create_dir_all(&root).expect("test scratch root");
    let dir = tempfile::tempdir_in(root).expect("peer scratch");
    let state_dir = dir.path().join("state");
    let store = Store::new(state_dir.join("state.json"));
    (dir, store, state_dir)
}

fn break_store(state_dir: &Path) {
    let _ = std::fs::remove_dir_all(state_dir);
    std::fs::write(state_dir, b"not a directory").expect("break store directory");
}

fn heal_store(state_dir: &Path) {
    std::fs::remove_file(state_dir).expect("remove broken store marker");
    std::fs::create_dir_all(state_dir).expect("restore store directory");
}

/// Stands in for an adapter worker: prompts and permission answers reach the
/// returned receiver in the order the controller sent them.
pub(super) fn attach_worker(
    controller: &mut Controller,
    segment: SegmentId,
) -> Receiver<WorkerCommand> {
    let (tx, rx) = mpsc::channel();
    controller.workers.insert(
        segment,
        WorkerHandle {
            worker: 1,
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            state: RuntimeState::Alive,
            setting_up: false,
            supports_images: false,
            supports_steering: false,
            join: None,
            pid: 0,
            reopenable: false,
            last_active: std::time::Instant::now(),
        },
    );
    rx
}

fn adapter_commands(commands: &Receiver<WorkerCommand>) -> Vec<String> {
    commands
        .try_iter()
        .filter_map(|command| match command {
            WorkerCommand::Prompt(prompt) => Some(format!("prompt:{}", prompt.text)),
            WorkerCommand::Permission { local_id, .. } => Some(format!("permission:{local_id}")),
            _ => None,
        })
        .collect()
}

/// Opens the session a prompt would use, so compaction and adapter turns can start.
pub(super) fn bound_segment(controller: &mut Controller, thread: ThreadId) -> SegmentId {
    let ChatState { threads, ids, .. } = &mut controller.chat;
    let thread = threads
        .iter_mut()
        .find(|candidate| candidate.id == thread)
        .expect("thread");
    let segment = thread.add_segment(ids, thread.agent);
    thread.bind_session(segment, "session-peer");
    segment
}

#[test]
fn project_git_settings_reach_new_and_busy_agents_in_that_project() {
    use crate::store::{GitSettings, ProjectSettings};

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("project");
    let other_workspace = root.path().join("other");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&other_workspace).unwrap();
    // An older projects file has no Git settings.
    std::fs::create_dir(root.path().join("config")).unwrap();
    std::fs::write(root.path().join("config/projects.json"), r#"{"folders":{}}"#).unwrap();
    let store = Store::new(root.path().join("state.json"));
    let mut controller =
        Controller::load(Some(store), Arc::new(|_| Err(LaunchError::MissingCommand)));
    let running = controller.create_thread(AgentId::Codex, &workspace);
    let segment = bound_segment(&mut controller, running);
    let commands = attach_worker(&mut controller, segment);
    controller.send_checked(running, "Do the work").unwrap();
    let receive_prompt = |commands: &Receiver<WorkerCommand>| {
        commands.try_iter().find_map(|command| match command {
            WorkerCommand::Prompt(prompt) => Some(prompt),
            _ => None,
        }).expect("agent prompt")
    };
    let initial = receive_prompt(&commands);
    assert!(initial.git_hint.contains("without asking for confirmation"));
    assert!(initial.git_hint.contains("Use a subject line only"));
    assert!(initial.git_hint.contains("Leave AI mentions and AI co-author trailers out"));

    let other = controller.create_thread(AgentId::Codex, &other_workspace);
    controller.test_mark_running(other);
    let mut settings = GitSettings {
        commit_body: true,
        attribution: true,
        commit_rules: "Use imperative subjects".into(),
        push_rules: "Push after checks pass".into(),
        release_rules: "Draft release notes".into(),
    };
    controller.set_project_git_settings(&workspace, settings.clone()).unwrap();
    settings.push_rules = "Push with upstream tracking".into();
    controller.set_project_git_settings(&workspace, settings.clone()).unwrap();
    assert_eq!(controller.thread(running).unwrap().queue.len(), 1);
    assert!(controller.thread(running).unwrap().queue[0].host);
    assert!(controller.thread(other).unwrap().queue.is_empty());

    assert!(controller.finish_prompt(segment, initial.ticket, Ok(StopReason::EndTurn)));
    let update = receive_prompt(&commands);
    assert!(update.text.contains("Git settings have changed"));
    for expected in [
        "Include a subject and a body",
        "Add a Co-Authored-By trailer",
        "Commit rules\nUse imperative subjects",
        "Push rules\nPush with upstream tracking",
        "Release rules\nDraft release notes",
    ] {
        assert!(update.git_hint.contains(expected), "{}", update.git_hint);
    }
    assert_eq!(controller.project_git_settings(&other_workspace), GitSettings::default());
    let project = ProjectSettings::workspace_key(&workspace);
    assert_eq!(ProjectSettings::load(root.path()).unwrap().git.get(&project), Some(&settings));

    let new = controller.create_thread(AgentId::Codex, &workspace);
    let new_segment = bound_segment(&mut controller, new);
    let new_commands = attach_worker(&mut controller, new_segment);
    controller.send_checked(new, "Start a new task").unwrap();
    assert_eq!(receive_prompt(&new_commands).git_hint, update.git_hint);
    controller.shutdown();
}

fn peer_receipts(controller: &Controller, sender: ThreadId, peer_id: &str) -> Vec<PeerStatus> {
    controller
        .thread(sender)
        .expect("sender")
        .messages
        .iter()
        .filter_map(|message| message.peer.as_ref())
        .filter(|peer| peer.id == peer_id && peer.direction == PeerDirection::Outgoing)
        .map(|peer| peer.status)
        .collect()
}

fn recipient_has_peer_prompt(controller: &Controller, recipient: ThreadId, peer_id: &str) -> bool {
    controller
        .thread(recipient)
        .expect("recipient")
        .messages
        .iter()
        .any(|message| {
            message
                .peer
                .as_ref()
                .is_some_and(|peer| peer.id == peer_id && peer.direction == PeerDirection::Incoming)
        })
}

pub(super) fn admit_peer(
    controller: &mut Controller,
    sender: ThreadId,
    recipient: ThreadId,
    peer_id: &str,
    text: &str,
) -> Result<PeerSendResult, SendRejection> {
    controller.send_peer_checked(
        sender,
        recipient,
        text.to_owned(),
        peer_id.to_owned(),
        1,
        vec![sender, recipient],
        false,
        Delivery::Steer,
    )
}

fn queue_texts(controller: &Controller, thread: ThreadId) -> Vec<&str> {
    let queue = &controller.thread(thread).expect("thread").queue;
    queue.iter().map(|entry| entry.text.as_str()).collect()
}

#[test]
fn replacing_drops_only_the_senders_waiting_messages() {
    let (dir, store, state_dir) = peer_scratch();
    let mut controller =
        Controller::load(Some(store), Arc::new(|_| Err(LaunchError::MissingCommand)));
    let sender = controller.create_thread(AgentId::Codex, dir.path());
    let other = controller.create_thread(AgentId::Codex, dir.path());
    let recipient = controller.create_thread(AgentId::OpenCode, dir.path());
    controller.test_mark_running(recipient);
    admit_peer(&mut controller, sender, recipient, "peer-old", "old").expect("old");
    admit_peer(&mut controller, other, recipient, "peer-other", "other").expect("other");
    assert!(controller.send_checked(recipient, "mine").expect("user send"));
    let replace = |controller: &mut Controller, id: &str, text: &str| {
        let chain = vec![sender, recipient];
        controller.send_peer_checked(sender, recipient, text.into(), id.into(), 1, chain, true, Delivery::Steer)
    };

    break_store(&state_dir);
    assert!(replace(&mut controller, "peer-lost", "lost").is_err());
    assert_eq!(queue_texts(&controller, recipient), ["old", "other", "mine"]);
    assert_eq!(peer_receipts(&controller, sender, "peer-old"), [PeerStatus::Queued]);

    heal_store(&state_dir);
    let sent = replace(&mut controller, "peer-new", "new").expect("replacement");
    assert_eq!(sent.status, "queued");
    assert_eq!(sent.replaced.len(), 1);
    assert_eq!(queue_texts(&controller, recipient), ["other", "mine", "new"]);
    assert_eq!(peer_receipts(&controller, sender, "peer-old"), [PeerStatus::Dropped]);
    assert_eq!(peer_receipts(&controller, sender, "peer-new"), [PeerStatus::Queued]);
    controller.shutdown();
}

/// A child of `parent` whose adapter is replaced by the returned receiver.
fn attached_child(
    controller: &mut Controller,
    parent: ThreadId,
) -> (ThreadId, SegmentId, Receiver<WorkerCommand>) {
    let connector = controller
        .create_connector(crate::agents::ConnectorTemplate::Codex, "Fixture".into())
        .expect("connector");
    let child = controller
        .create_subagent(parent, connector, "Child", None, None)
        .expect("child");
    let segment = bound_segment(controller, child);
    let commands = attach_worker(controller, segment);
    (child, segment, commands)
}

#[test]
fn an_urgent_message_is_steered_or_queued_first() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let parent = controller.create_thread(AgentId::OpenCode, std::env::temp_dir());
    controller.chat.thread_mut(parent).expect("parent").dispatch_paused = true;
    let (child, segment, commands) = attached_child(&mut controller, parent);
    let agent = controller.thread(child).expect("child").agent;
    let set_steering = |controller: &mut Controller, steering| {
        let mut setting = controller.agents.get(agent).expect("setting").clone();
        setting.steering = steering;
        controller.upsert_agent_setting(setting);
    };
    set_steering(&mut controller, false);
    let send = |controller: &mut Controller, text: &str, urgent| {
        let options = ChildSendOptions {
            delivery: if urgent { Delivery::Urgent } else { Delivery::Steer },
            ..ChildSendOptions::default()
        };
        controller.send_subagent_from(parent, child, text.into(), None, Vec::new(), options)
    };
    send(&mut controller, "task", true).expect("an idle child starts");
    send(&mut controller, "later", false).expect("queued");
    let off = send(&mut controller, "steering is off", true).expect("queued");
    assert!(!off.steering);
    set_steering(&mut controller, true);
    let unsupported = send(&mut controller, "not advertised", true).expect("queued");
    assert!(!unsupported.steering);
    assert_eq!(queue_texts(&controller, child), ["not advertised", "steering is off", "later"]);
    for sent in [off, unsupported] {
        assert!(controller.remove_queue(child, sent.queue_entry.expect("entry")));
    }
    assert!(commands.try_iter().all(|command| !matches!(command, WorkerCommand::Steer(_))));
    controller.workers.get_mut(&segment).expect("worker").supports_steering = true;

    let ticket = controller.thread(child).expect("child").active_ticket().expect("turn");
    let session = || SessionId::new("session-peer");
    let steered = |controller: &mut Controller, text: &str, result| {
        let sent = send(controller, text, true).expect("steered");
        assert!(sent.steering);
        assert_eq!(queue_texts(controller, child), [text, "later"], "ahead of the queue");
        let entry = sent.queue_entry.expect("entry");
        assert!(commands.try_iter().any(
            |command| matches!(command, WorkerCommand::Steer(steer) if matches!(steer.target, SteerTarget::Queue(id) if id == entry))
        ));
        assert!(controller.finish_steer(segment, ticket, entry, session(), result));
    };
    steered(&mut controller, "now", SteerResult::Injected);
    let thread = controller.thread(child).expect("child");
    let injected = thread.messages.last().expect("message");
    assert_eq!((injected.text.as_str(), injected.turn), ("now", Some(ticket.turn)));
    assert!(matches!(injected.origin, Some(MessageOrigin::Agent { thread, .. }) if thread == parent));
    assert_eq!(queue_texts(&controller, child), ["later"]);
    assert!(controller.thread(parent).expect("parent").queue.is_empty());

    steered(&mut controller, "unclear", SteerResult::Uncertain("lost".into()));
    let update = queue_texts(&controller, parent).join("\n");
    assert!(update.contains("unclear whether your message arrived"), "{update}");
    assert!(controller.thread(child).expect("child").dispatch_paused);
    controller.shutdown();
}

/// The queued messages that the adapter was just asked to steer, by their text.
fn steered(controller: &Controller, thread: ThreadId, commands: &Receiver<WorkerCommand>) -> Vec<String> {
    let queue = &controller.thread(thread).expect("thread").queue;
    commands
        .try_iter()
        .filter_map(|command| match command {
            WorkerCommand::Steer(steer) => match steer.target {
                SteerTarget::Queue(entry) => queue.iter().find(|queued| queued.id == entry),
                _ => None,
            },
            _ => None,
        })
        .map(|queued| queued.text.clone())
        .collect()
}

#[test]
fn the_users_queue_is_steered_in_order() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let parent = controller.create_thread(AgentId::OpenCode, std::env::temp_dir());
    controller.chat.thread_mut(parent).expect("parent").dispatch_paused = true;
    let peer = controller.create_thread(AgentId::Codex, std::env::temp_dir());
    let (child, segment, commands) = attached_child(&mut controller, parent);
    let send = |controller: &mut Controller, text: &str| {
        assert!(controller.send_child_from_user(child, text).expect("user send"));
    };
    let send_and_steer = |controller: &mut Controller, text: &str| {
        assert!(controller.send_child_from_user(child, text).expect("user send"));
        controller.steer_queue(child);
    };
    send_and_steer(&mut controller, "task");
    assert!(queue_texts(&controller, child).is_empty(), "an idle chat only starts");
    send(&mut controller, "first");
    controller
        .send_subagent_from(parent, child, "from parent".into(), None, Vec::new(), ChildSendOptions::default())
        .expect("parent send");
    admit_peer(&mut controller, peer, child, "peer-one", "from peer").expect("peer");
    {
        let ChatState { threads, ids, .. } = &mut controller.chat;
        let thread = threads.iter_mut().find(|thread| thread.id == child).expect("child");
        thread.deliver_host_prompt(ids, "report".into(), "line", "", false);
    }
    send_and_steer(&mut controller, "no adapter support yet");
    assert!(steered(&controller, child, &commands).is_empty(), "it stays queued");

    controller.workers.get_mut(&segment).expect("worker").supports_steering = true;
    send_and_steer(&mut controller, "typed");

    let ticket = controller.thread(child).expect("child").active_ticket().expect("turn");
    let finish = |controller: &mut Controller, text: &str, result| {
        let thread = controller.thread(child).expect("child");
        let entry = thread.queue.iter().find(|queued| queued.text == text).expect("queued").id;
        assert!(controller.finish_steer(segment, ticket, entry, SessionId::new("session-peer"), result));
    };
    let waits = |controller: &Controller| {
        let queue = &controller.thread(child).expect("child").queue;
        queue
            .iter()
            .filter(|queued| controller.steer_waiting(child, queued.id))
            .map(|queued| queued.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(steered(&controller, child, &commands), ["first"], "one at a time");
    assert_eq!(waits(&controller), ["from parent", "from peer", "no adapter support yet", "typed"]);
    finish(&mut controller, "first", SteerResult::Injected);
    assert_eq!(steered(&controller, child, &commands), ["from parent"], "agents go too");
    finish(&mut controller, "from parent", SteerResult::Injected);
    assert_eq!(steered(&controller, child, &commands), ["from peer"]);
    finish(&mut controller, "from peer", SteerResult::Injected);
    assert_eq!(steered(&controller, child, &commands), ["no adapter support yet"]);
    finish(&mut controller, "no adapter support yet", SteerResult::PromptRequired);
    assert!(steered(&controller, child, &commands).is_empty(), "a refusal ends the run");
    assert!(waits(&controller).is_empty());
    assert_eq!(queue_texts(&controller, child), ["report", "no adapter support yet", "typed"]);

    // With an empty input only the queue goes.
    assert!(controller.steer_queue(child));
    assert_eq!(steered(&controller, child, &commands), ["no adapter support yet"]);
    finish(&mut controller, "no adapter support yet", SteerResult::Injected);
    assert_eq!(steered(&controller, child, &commands), ["typed"]);
    finish(&mut controller, "typed", SteerResult::Injected);
    assert_eq!(queue_texts(&controller, child), ["report"]);
    assert!(!controller.steer_queue(child), "a report waits for the turn to end");
    let thread = controller.thread(child).expect("child");
    let taken = thread
        .messages
        .iter()
        .filter(|message| message.kind == MessageKind::User && message.turn == Some(ticket.turn))
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(taken, ["task", "first", "from parent", "from peer", "no adapter support yet", "typed"]);
    controller.shutdown();
}

/// A running chat whose adapter can be steered and is replaced by the returned
/// receiver.
pub(super) fn steerable_chat(
    controller: &mut Controller,
) -> (ThreadId, TurnTicket, Receiver<WorkerCommand>) {
    let connector = controller
        .create_connector(crate::agents::ConnectorTemplate::Codex, "Fixture".into())
        .expect("connector");
    let chat = controller.create_thread(connector, std::env::temp_dir());
    let segment = bound_segment(controller, chat);
    let commands = attach_worker(controller, segment);
    controller.workers.get_mut(&segment).expect("worker").supports_steering = true;
    assert!(controller.send_checked(chat, "task").expect("send"));
    let ticket = controller.thread(chat).expect("chat").active_ticket().expect("turn");
    (chat, ticket, commands)
}

fn worker_event(controller: &mut Controller, ticket: TurnTicket, kind: WorkerEventKind) {
    let generation = controller
        .thread(ticket.thread)
        .and_then(|thread| thread.segment(ticket.segment))
        .expect("segment")
        .generation;
    controller.apply(WorkerEvent { worker: 1, segment: ticket.segment, generation, kind });
}

fn end_tool(controller: &mut Controller, ticket: TurnTicket, call: &str) {
    let tool = acp::wire::ToolCall::new(call.to_owned(), "Run").status(acp::wire::ToolCallStatus::Completed);
    let kind = WorkerEventKind::Update {
        session: SessionId::new("session-peer"),
        ticket: Some(ticket),
        update: Box::new(SessionUpdate::ToolCall(tool)),
    };
    worker_event(controller, ticket, kind);
}

fn end_turn(controller: &mut Controller, ticket: TurnTicket, reason: acp::wire::StopReason) {
    worker_event(controller, ticket, WorkerEventKind::PromptFinished { ticket, result: Ok(reason) });
}

fn entry(controller: &Controller, thread: ThreadId, text: &str) -> QueueEntryId {
    let queue = &controller.thread(thread).expect("thread").queue;
    queue.iter().find(|queued| queued.text == text).expect("queued").id
}

fn take_steer(controller: &mut Controller, ticket: TurnTicket, text: &str) {
    let id = entry(controller, ticket.thread, text);
    let session = SessionId::new("session-peer");
    assert!(controller.finish_steer(ticket.segment, ticket, id, session, SteerResult::Injected));
}

#[test]
fn the_queue_goes_in_after_a_tool_call_and_waits_from_the_edited_message_on() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    for text in ["first", "second", "third"] {
        assert!(controller.send_checked(chat, text).expect("queued"));
    }
    assert!(steered(&controller, chat, &commands).is_empty(), "no tool call has ended");

    let second = entry(&controller, chat, "second");
    controller.hold_queue(None, Some((chat, second)));
    end_tool(&mut controller, ticket, "one");
    assert_eq!(steered(&controller, chat, &commands), ["first"]);
    take_steer(&mut controller, ticket, "first");
    assert!(steered(&controller, chat, &commands).is_empty(), "the edited one waits");
    end_tool(&mut controller, ticket, "two");
    assert!(steered(&controller, chat, &commands).is_empty(), "and the one after it");

    controller.hold_queue(None, None);
    assert!(steered(&controller, chat, &commands).is_empty(), "until the next tool call ends");
    end_tool(&mut controller, ticket, "three");
    assert_eq!(steered(&controller, chat, &commands), ["second"]);
    take_steer(&mut controller, ticket, "second");
    assert_eq!(steered(&controller, chat, &commands), ["third"]);
    controller.shutdown();
}

#[test]
fn messages_of_agents_go_into_the_running_turn_with_their_sender() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let sender = controller.create_thread(AgentId::Codex, std::env::temp_dir());
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    let later = controller
        .send_peer_checked(sender, chat, "later".into(), "peer-later".into(), 1, vec![sender, chat], false, Delivery::AfterTurn)
        .expect("after the turn");
    assert_eq!(later.status, "queued");
    admit_peer(&mut controller, sender, chat, "peer-now", "now").expect("peer");
    commands.try_iter().count();
    assert_eq!(controller.peer_lineage(chat), None, "the user started this turn");

    end_tool(&mut controller, ticket, "one");
    let notes: Vec<_> = commands
        .try_iter()
        .filter_map(|command| match command {
            WorkerCommand::Steer(steer) => Some((steer.text, steer.sender_note)),
            _ => None,
        })
        .collect();
    let [(text, Some(note))] = notes.as_slice() else {
        panic!("one steered message with its sender: {notes:?}");
    };
    assert_eq!(text, "now");
    assert!(note.contains(&format!("agent chat #{}", sender.get())), "{note}");
    assert!(note.ends_with("not from the user."), "{note}");
    assert_eq!(controller.peer_lineage(chat), Some((1, vec![sender, chat])), "on its way");

    take_steer(&mut controller, ticket, "now");
    assert_eq!(queue_texts(&controller, chat), ["later"]);
    assert_eq!(peer_receipts(&controller, sender, "peer-now"), [PeerStatus::Delivered]);
    assert_eq!(peer_receipts(&controller, sender, "peer-later"), [PeerStatus::Queued]);
    assert_eq!(controller.peer_lineage(chat), Some((1, vec![sender, chat])), "counts for loops");
    let taken = controller.thread(chat).expect("chat").messages.last().expect("message").clone();
    assert_eq!((taken.text.as_str(), taken.turn), ("now", Some(ticket.turn)));
    assert_eq!(taken.peer.as_ref().expect("peer").status, PeerStatus::Delivered);

    end_turn(&mut controller, ticket, acp::wire::StopReason::EndTurn);
    assert_eq!(adapter_commands(&commands), ["prompt:later"]);
    assert_eq!(peer_receipts(&controller, sender, "peer-later"), [PeerStatus::Delivered]);
    controller.shutdown();
}

#[test]
fn a_peer_message_of_unclear_delivery_can_be_removed() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let sender = controller.create_thread(AgentId::Codex, std::env::temp_dir());
    let (chat, ticket, _commands) = steerable_chat(&mut controller);
    admit_peer(&mut controller, sender, chat, "peer-one", "lost").expect("peer");
    let lost = entry(&controller, chat, "lost");
    assert!(!controller.remove_queue(chat, lost), "another chat's message stays");
    end_tool(&mut controller, ticket, "one");
    let session = SessionId::new("session-peer");
    let unclear = SteerResult::Uncertain("lost".into());
    assert!(controller.finish_steer(ticket.segment, ticket, lost, session, unclear));
    assert!(controller.remove_queue(chat, lost));
    assert_eq!(peer_receipts(&controller, sender, "peer-one"), [PeerStatus::Dropped]);
    controller.shutdown();
}

#[test]
fn reports_with_a_question_or_a_failure_reach_the_running_turn_at_once() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let (parent, ticket, commands) = steerable_chat(&mut controller);
    let finish_child = |controller: &mut Controller, reply: Option<&str>| {
        let connector = controller.thread(parent).expect("parent").agent;
        let child = controller
            .create_subagent(parent, connector, "Child", None, None)
            .expect("child");
        let segment = bound_segment(controller, child);
        let _child_commands = attach_worker(controller, segment);
        controller.send_subagent(child, "task".into()).expect("starts");
        let ticket = controller.thread(child).expect("child").active_ticket().expect("turn");
        if let Some(reply) = reply {
            let chunk = acp::wire::ContentChunk::new(reply.to_owned().into());
            let kind = WorkerEventKind::Update {
                session: SessionId::new("session-peer"),
                ticket: Some(ticket),
                update: Box::new(SessionUpdate::AgentMessageChunk(chunk)),
            };
            worker_event(controller, ticket, kind);
        }
        let result = match reply {
            Some(_) => Ok(acp::wire::StopReason::EndTurn),
            None => Err("the adapter broke".into()),
        };
        worker_event(controller, ticket, WorkerEventKind::PromptFinished { ticket, result });
        // The report may first look up what the turn did.
        let since = Instant::now();
        while since.elapsed() < Duration::from_millis(500) {
            controller.poll_child_updates();
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    };
    let reports = |commands: &Receiver<WorkerCommand>| -> Vec<String> {
        let steers = commands.try_iter().filter_map(|command| match command {
            WorkerCommand::Steer(steer) => Some(steer.text),
            _ => None,
        });
        steers.collect()
    };

    finish_child(&mut controller, Some("Done."));
    assert!(reports(&commands).is_empty(), "a finished child waits");

    let asking = finish_child(&mut controller, Some("Which database?"));
    let sent = reports(&commands);
    let [report] = sent.as_slice() else {
        panic!("one steered report: {sent:?}");
    };
    assert!(report.contains("waiting for a decision"), "{report}");
    assert!(report.contains(&format!("- #{} ", asking.get())), "{report}");
    let entry = controller.thread(parent).expect("parent").queue[0].id;
    let session = SessionId::new("session-peer");
    assert!(controller.finish_steer(ticket.segment, ticket, entry, session, SteerResult::Injected));
    let taken = controller.thread(parent).expect("parent").messages.last().expect("message");
    assert!(taken.is_host_prompt() && taken.turn == Some(ticket.turn), "{taken:?}");

    finish_child(&mut controller, None);
    let sent = reports(&commands);
    assert!(sent.len() == 1 && sent[0].contains("turn failed"), "{sent:?}");
    controller.shutdown();
}

#[test]
fn a_slash_command_and_what_follows_it_are_not_steered() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    for text in ["/tmp/log is full", "/compact", "after it"] {
        assert!(controller.send_checked(chat, text).expect("queued"));
    }
    end_tool(&mut controller, ticket, "one");
    assert_eq!(steered(&controller, chat, &commands), ["/tmp/log is full"]);
    take_steer(&mut controller, ticket, "/tmp/log is full");
    end_tool(&mut controller, ticket, "two");
    assert!(steered(&controller, chat, &commands).is_empty());
    assert_eq!(queue_texts(&controller, chat), ["/compact", "after it"]);
    controller.shutdown();
}

#[test]
fn an_edited_message_is_not_the_next_prompt_until_the_edit_ends() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    assert!(controller.send_checked(chat, "follow up").expect("queued"));
    let edited = entry(&controller, chat, "follow up");
    controller.hold_queue(Some(7), Some((chat, edited)));
    commands.try_iter().count();

    end_turn(&mut controller, ticket, acp::wire::StopReason::EndTurn);
    assert!(adapter_commands(&commands).is_empty());
    assert_eq!(queue_texts(&controller, chat), ["follow up"]);
    assert!(controller.edit_queue(chat, edited, "follow up, edited"));
    // The window that edited it is gone.
    controller.release_queue_holds(|_| false);
    assert_eq!(adapter_commands(&commands), ["prompt:follow up, edited"]);
    controller.shutdown();
}

#[test]
fn stop_hands_over_an_edited_message_once_the_edit_ends() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    assert!(controller.send_checked(chat, "follow up").expect("queued"));
    let edited = entry(&controller, chat, "follow up");
    controller.hold_queue(None, Some((chat, edited)));
    assert!(controller.stop_checked(chat).expect("stop"));
    commands.try_iter().count();
    end_turn(&mut controller, ticket, acp::wire::StopReason::Cancelled);
    assert!(adapter_commands(&commands).is_empty());
    controller.hold_queue(None, None);
    assert_eq!(adapter_commands(&commands), ["prompt:follow up"]);
    controller.shutdown();
}

#[test]
fn send_all_interrupts_and_sends_the_users_messages_as_one_prompt() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let peer = controller.create_thread(AgentId::Codex, std::env::temp_dir());
    let (chat, ticket, commands) = steerable_chat(&mut controller);
    let cancels = |commands: &Receiver<WorkerCommand>| {
        commands.try_iter().filter(|command| matches!(command, WorkerCommand::Cancel)).count()
    };
    admit_peer(&mut controller, peer, chat, "peer-one", "from peer").expect("peer");
    commands.try_iter().count();
    assert!(!controller.send_all(chat, None, false).expect("nothing to send"));
    assert_eq!(cancels(&commands), 0, "nothing is interrupted");

    for text in ["first", "second"] {
        assert!(controller.send_checked(chat, text).expect("queued"));
    }
    let second = entry(&controller, chat, "second");
    controller.hold_queue(None, Some((chat, second)));
    assert!(controller.edit_queue(chat, second, "second, edited"));
    assert!(controller.send_all(chat, Some(("typed".into(), Vec::new())), false).expect("sent"));
    assert_eq!(cancels(&commands), 1);

    end_turn(&mut controller, ticket, acp::wire::StopReason::Cancelled);
    let prompt = commands
        .try_iter()
        .find_map(|command| match command {
            WorkerCommand::Prompt(prompt) => Some(prompt),
            _ => None,
        })
        .expect("one prompt");
    assert_eq!(prompt.text, "first");
    let more: Vec<_> = prompt.more.iter().map(|message| message.text.as_str()).collect();
    assert_eq!(more, ["second, edited", "typed"]);
    assert_eq!(queue_texts(&controller, chat), ["from peer"], "other agents' messages stay");
    let turn = prompt.ticket.turn;
    let sent: Vec<_> = controller
        .thread(chat)
        .expect("chat")
        .messages
        .iter()
        .filter(|message| message.kind == MessageKind::User && message.turn == Some(turn))
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(sent, ["first", "second, edited", "typed"]);
    controller.shutdown();
}

#[test]
fn send_all_keeps_a_stopped_subagents_order() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let parent = controller.create_thread(AgentId::OpenCode, std::env::temp_dir());
    controller.chat.thread_mut(parent).expect("parent").dispatch_paused = true;
    let (child, _, commands) = attached_child(&mut controller, parent);
    assert!(controller.send_child_from_user(child, "task").expect("send"));
    assert!(controller.send_child_from_user(child, "held back").expect("queued"));
    let ticket = controller.thread(child).expect("child").active_ticket().expect("turn");
    assert!(controller.stop_checked(child).expect("stop"));
    end_turn(&mut controller, ticket, acp::wire::StopReason::Cancelled);
    assert!(controller.thread(child).expect("child").dispatch_paused);
    commands.try_iter().count();

    assert!(controller.send_all(child, Some(("typed".into(), Vec::new())), true).expect("sent"));
    let prompt = commands
        .try_iter()
        .find_map(|command| match command {
            WorkerCommand::Prompt(prompt) => Some(prompt),
            _ => None,
        })
        .expect("one prompt");
    assert_eq!(prompt.text, "held back");
    assert_eq!(prompt.more.len(), 1);
    assert!(queue_texts(&controller, child).is_empty());
    controller.shutdown();
}

#[test]
fn a_replacement_resumes_a_stopped_child_without_its_old_queue() {
    let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
    let parent = controller.create_thread(AgentId::OpenCode, std::env::temp_dir());
    let (child, segment, commands) = attached_child(&mut controller, parent);
    let send = |controller: &mut Controller, text: &str, replace| {
        controller
            .send_subagent_from(
                parent,
                child,
                text.into(),
                None,
                Vec::new(),
                ChildSendOptions {
                    replace,
                    ..ChildSendOptions::default()
                },
            )
            .expect("send")
    };
    assert_eq!(send(&mut controller, "first", false).queue_entry, None);
    let outdated = send(&mut controller, "outdated", false).queue_entry.expect("queued");
    assert!(controller.stop_subagent(child, parent).expect("stop").0);
    let ticket = controller.thread(child).expect("child").active_ticket().expect("turn");
    assert!(controller.finish_prompt(segment, ticket, Ok(StopReason::Cancelled)));

    let sent = send(&mut controller, "newer", true);
    assert_eq!(sent.replaced, [outdated]);
    assert_eq!(sent.queue_entry, None, "the replacement starts at once");
    let prompts = adapter_commands(&commands);
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[1].contains("newer"), "{prompts:?}");
    assert!(queue_texts(&controller, child).is_empty());
    controller.shutdown();
}

/// Opens a compaction turn exactly as `compact` does. Its effect is not
/// dispatched, so the test decides when the adapter finishes.
fn start_compaction_for_test(controller: &mut Controller, thread: ThreadId) -> TurnTicket {
    let ChatState { threads, ids, .. } = &mut controller.chat;
    let effect = threads
        .iter_mut()
        .find(|candidate| candidate.id == thread)
        .expect("thread")
        .start_compaction(ids, "/compact")
        .expect("compaction starts");
    let ticket = effect.ticket();
    controller.compactions.insert(
        thread,
        CompactRun {
            ticket,
            adapter_id: None,
            started: false,
            confirmed: false,
            cancelled: false,
            error: None,
        },
    );
    ticket
}

/// Opens an adapter-initiated turn on the bound segment, as unsolicited output does.
pub(super) fn start_agent_turn_for_test(
    controller: &mut Controller,
    thread: ThreadId,
    segment: SegmentId,
) -> TurnTicket {
    let ChatState { threads, ids, .. } = &mut controller.chat;
    let ticket = threads
        .iter_mut()
        .find(|candidate| candidate.id == thread)
        .expect("thread")
        .start_agent_turn(ids, segment)
        .expect("agent turn starts");
    controller.agent_turns.insert(
        thread,
        AgentTurnWatch {
            ticket,
            last_update: Instant::now(),
        },
    );
    ticket
}

#[test]
fn compaction_completion_commits_the_queued_peer_before_its_prompt() {
    let (dir, store, _) = peer_scratch();
    let mut controller = Controller::load(
        Some(store.clone()),
        Arc::new(|_| Err(LaunchError::MissingCommand)),
    );
    let sender = controller.create_thread(AgentId::Codex, dir.path());
    let recipient = controller.create_thread(AgentId::OpenCode, dir.path());
    let segment = bound_segment(&mut controller, recipient);
    let commands = attach_worker(&mut controller, segment);
    let ticket = start_compaction_for_test(&mut controller, recipient);
    let queued = admit_peer(
        &mut controller,
        sender,
        recipient,
        "peer-compact",
        "after compact",
    )
    .expect("peer queues behind the compaction");
    assert_eq!(queued.status, "queued");

    assert!(controller.finish_prompt(segment, ticket, Ok(StopReason::EndTurn)));

    assert_eq!(adapter_commands(&commands), ["prompt:after compact"]);
    let transcript = &controller.thread(recipient).unwrap().messages;
    assert!(transcript.iter().any(|message| {
        message.kind == MessageKind::Notice && message.text == compaction::UNCONFIRMED
    }));
    assert!(!transcript.iter().any(|message| message.kind == MessageKind::Compacted));
    assert_eq!(
        peer_receipts(&controller, sender, "peer-compact"),
        [PeerStatus::Delivered]
    );
    let saved = store.load().expect("saved state");
    let saved_sender = saved
        .threads
        .iter()
        .find(|thread| thread.id == sender)
        .expect("saved sender");
    assert!(
        saved_sender
            .messages
            .iter()
            .filter_map(|message| message.peer.as_ref())
            .any(|peer| peer.id == "peer-compact" && peer.status == PeerStatus::Delivered),
        "the delivered receipt must be durable before the prompt is sent"
    );
    controller.shutdown();
}

#[test]
fn compaction_completion_holds_the_peer_when_its_commit_fails() {
    let (dir, store, state_dir) = peer_scratch();
    let mut controller =
        Controller::load(Some(store), Arc::new(|_| Err(LaunchError::MissingCommand)));
    let sender = controller.create_thread(AgentId::Codex, dir.path());
    let recipient = controller.create_thread(AgentId::OpenCode, dir.path());
    let segment = bound_segment(&mut controller, recipient);
    let commands = attach_worker(&mut controller, segment);
    let ticket = start_compaction_for_test(&mut controller, recipient);
    admit_peer(
        &mut controller,
        sender,
        recipient,
        "peer-compact",
        "after compact",
    )
    .expect("peer queues behind the compaction");

    use crate::acp::wire::{CompactionStatus, CompactionUpdate};
    assert!(controller.apply_compaction_update(
        recipient, segment, Some(ticket),
        &CompactionUpdate::new("fixture-compaction", CompactionStatus::Completed),
    ));
    break_store(&state_dir);
    assert!(controller.finish_prompt(segment, ticket, Ok(StopReason::EndTurn)));

    assert!(
        adapter_commands(&commands).is_empty(),
        "a failed commit must not send the peer prompt"
    );
    let thread = controller.thread(recipient).expect("recipient");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(
        thread.dispatch_paused,
        "the held queue waits for an explicit resume"
    );
    assert_eq!(thread.queue.len(), 1, "the peer stays queued");
    assert!(!recipient_has_peer_prompt(
        &controller,
        recipient,
        "peer-compact"
    ));
    assert_eq!(
        peer_receipts(&controller, sender, "peer-compact"),
        [PeerStatus::Queued]
    );
    assert!(
        thread
            .messages
            .iter()
            .any(|message| message.kind == MessageKind::Compacted),
        "the completed compaction stays in the transcript"
    );
    controller.shutdown();
}

#[test]
fn peer_admission_leaves_an_adapter_turn_and_permission_intact_until_retry_succeeds() {
    let (dir, store, state_dir) = peer_scratch();
    let mut controller =
        Controller::load(Some(store), Arc::new(|_| Err(LaunchError::MissingCommand)));
    let sender = controller.create_thread(AgentId::Codex, dir.path());
    let recipient = controller.create_thread(AgentId::OpenCode, dir.path());
    let segment = bound_segment(&mut controller, recipient);
    let commands = attach_worker(&mut controller, segment);
    let ticket = start_agent_turn_for_test(&mut controller, recipient, segment);
    let permission_tx = controller.workers[&segment].tx.clone();
    controller.permissions.push(PendingPermission {
        view: PermissionView {
            id: PermissionId(7),
            thread: recipient,
            title: "Write fixture file".into(),
            options: vec!["Allow once".into(), "Reject".into()],
            request_id: None,
        },
        segment,
        ticket,
        option_ids: vec!["allow-once".into(), "reject".into()],
        local_id: 7,
        request_id: None,
        tx: permission_tx,
    });
    let active_turn = |controller: &Controller| {
        controller
            .chat
            .thread(recipient)
            .and_then(Thread::active_turn)
            .map(|active| active.ticket(recipient))
    };

    break_store(&state_dir);
    let failed = admit_peer(&mut controller, sender, recipient, "peer-hold", "later");
    assert!(
        matches!(failed, Err(SendRejection::StoreFailed(_))),
        "{failed:?}"
    );
    assert_eq!(active_turn(&controller), Some(ticket));
    assert!(controller.permission_for(recipient).is_some());
    assert!(
        controller
            .chat
            .thread(recipient)
            .expect("recipient")
            .queue
            .is_empty()
    );
    assert!(peer_receipts(&controller, sender, "peer-hold").is_empty());

    heal_store(&state_dir);
    let queued = admit_peer(&mut controller, sender, recipient, "peer-hold", "later")
        .expect("retry admits the peer");
    assert_eq!(queued.status, "queued");
    assert_eq!(active_turn(&controller), Some(ticket));
    assert!(controller.permission_for(recipient).is_some());
    assert_eq!(
        controller
            .chat
            .thread(recipient)
            .expect("recipient")
            .queue
            .len(),
        1
    );
    assert_eq!(
        peer_receipts(&controller, sender, "peer-hold"),
        [PeerStatus::Queued]
    );
    assert!(
        adapter_commands(&commands).is_empty(),
        "the peer waits behind the turn"
    );

    assert!(controller.resolve_permission(PermissionId(7), Some(0)));
    assert_eq!(adapter_commands(&commands), ["permission:7"]);
    assert_eq!(active_turn(&controller), Some(ticket));

    assert!(controller.finish_prompt(segment, ticket, Ok(StopReason::EndTurn)));
    assert_eq!(adapter_commands(&commands), ["prompt:later"]);
    assert_eq!(
        peer_receipts(&controller, sender, "peer-hold"),
        [PeerStatus::Delivered]
    );
    assert!(
        controller
            .chat
            .thread(recipient)
            .expect("recipient")
            .queue
            .is_empty()
    );
    controller.shutdown();
}
