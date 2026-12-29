//! The Antigravity connector against a fixture that refuses sessions until the
//! client signs in, as Google's adapter does. No account or network is used.

use crate::support::scratch;
use akerflux::agents::{self, AgentId, CheckError, ConnectorTemplate};
use akerflux::app::Controller;
use akerflux::domain::ThreadId;
use akerflux::store::AgentSetting;
use akerflux::ui::{AgentConfig, AppBridge, AppWindow};
use slint::{Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const FIXTURE: &str = env!("CARGO_BIN_EXE_acp-fixture");
const TIMEOUT: Duration = Duration::from_secs(15);
const KEY: &str = "GEMINI_API_KEY=fixture-key";

struct Adapter {
    _dir: tempfile::TempDir,
    login: PathBuf,
    calls: PathBuf,
    workspace: PathBuf,
}

impl Adapter {
    fn new() -> Self {
        let dir = scratch();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        Self {
            login: dir.path().join("login"),
            calls: dir.path().join("calls"),
            workspace,
            _dir: dir,
        }
    }

    fn args(&self, mode: &str) -> String {
        shell_words::join([
            "--mode",
            mode,
            "--saved-login",
            self.login.to_str().expect("UTF-8 path"),
            "--marker-file",
            self.calls.to_str().expect("UTF-8 path"),
        ])
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(&self.calls).unwrap_or_default()
    }

    /// The launch path of the app: every connector starts with its own Env.
    fn controller(&self) -> Controller {
        let mut controller = Controller::production(None);
        controller.upsert_agent_setting(AgentSetting {
            id: "opencode".into(),
            enabled: true,
            command: FIXTURE.into(),
            args: "--mode basic".into(),
            ..Default::default()
        });
        controller
    }

    fn connector(&self, controller: &mut Controller, env: &str) -> AgentId {
        let agent = controller
            .create_connector(ConnectorTemplate::Antigravity, "Antigravity".into())
            .expect("connector");
        let setting = controller.agent_setting(agent).expect("setting");
        assert_eq!(setting.command, "agy");
        assert_eq!(setting.args, "acp --process-per-session");
        controller.upsert_agent_setting(AgentSetting {
            command: FIXTURE.into(),
            args: self.args("google-auth"),
            env: env.into(),
            ..setting
        });
        agent
    }
}

fn pump(controller: &mut Controller, mut done: impl FnMut(&Controller) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(controller) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the chat: {:?}",
            controller
                .threads()
                .iter()
                .map(|thread| (controller.thread_state(thread.id), &thread.messages))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
        controller.poll();
    }
}

fn transcript(controller: &Controller, thread: ThreadId) -> String {
    controller
        .thread(thread)
        .expect("thread")
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn check(adapter: &Adapter, env: &str) -> Result<agents::AgentCheck, CheckError> {
    agents::check_fields(FIXTURE, &adapter.args("google-auth"), env, TIMEOUT)
}

#[test]
fn a_check_reports_a_missing_sign_in_and_accepts_a_key() {
    let adapter = Adapter::new();
    assert!(matches!(
        check(&adapter, ""),
        Err(CheckError::SignInRequired)
    ));
    assert!(matches!(
        check(&adapter, "GEMINI_API_KEY="),
        Err(CheckError::SignInRequired)
    ));
    check(&adapter, KEY).expect("a key signs in");
    assert_eq!(adapter.calls().matches("authenticate").count(), 1);
    assert!(!adapter.login.exists(), "a key saves no Google login");
}

#[test]
fn a_google_sign_in_carries_over_to_new_processes() {
    let adapter = Adapter::new();
    let launch = |mode| agents::launch_from_fields(FIXTURE, &adapter.args(mode), "").unwrap();
    agents::sign_in_with_google(launch("google-auth"), &AtomicBool::new(false), TIMEOUT)
        .expect("sign in");
    check(&adapter, "").expect("a new process uses the saved login");
    assert_eq!(
        adapter.calls().matches("authenticate").count(),
        1,
        "a check must never open the browser"
    );
}

#[test]
fn an_unfinished_google_sign_in_can_be_cancelled() {
    let adapter = Adapter::new();
    let launch =
        agents::launch_from_fields(FIXTURE, &adapter.args("google-auth-stuck"), "").unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = {
        let cancel = cancel.clone();
        std::thread::spawn(move || agents::sign_in_with_google(launch, &cancel, TIMEOUT * 4))
    };
    let deadline = Instant::now() + TIMEOUT;
    while !adapter.calls().contains("authenticate oauth-personal") {
        assert!(Instant::now() < deadline, "the sign-in never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    cancel.store(true, Ordering::SeqCst);
    assert!(matches!(
        worker.join().unwrap(),
        Err(CheckError::SignInCancelled)
    ));
}

#[test]
fn a_chat_uses_the_connector_key() {
    let adapter = Adapter::new();
    let mut controller = adapter.controller();
    let agent = adapter.connector(&mut controller, KEY);
    let thread = controller.create_thread(agent, &adapter.workspace);
    assert!(controller.send(thread, "Hello"));
    pump(&mut controller, |controller| {
        controller.thread_state(thread) == "idle" && adapter.calls().contains("prompt:")
    });
    assert!(adapter.calls().contains("authenticate gemini-api-key"));
    controller.shutdown();
}

#[test]
fn a_signed_out_chat_opens_a_dialog_and_marks_only_its_connector() {
    i_slint_backend_testing::init_no_event_loop();
    let adapter = Adapter::new();
    let mut controller = adapter.controller();
    let agent = adapter.connector(&mut controller, "");
    let other = adapter.connector(&mut controller, KEY);
    let ui = AppWindow::new().expect("headless window");
    let mut config = card(Path::new(FIXTURE), adapter.args("google-auth"));
    config.id = agent.as_str().as_ref().into();
    config.enabled = true;
    let configs = Rc::new(VecModel::from(vec![config]));
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(controller)), configs.clone());
    ui.set_new_thread_workspace(adapter.workspace.display().to_string().into());
    ui.set_new_thread_agent_index(0);
    ui.invoke_new_thread_submit();
    let thread = bridge.controller.borrow().selection().expect("new chat");
    let deadline = Instant::now() + TIMEOUT;
    while ui.get_sign_in_title().is_empty() {
        assert!(Instant::now() < deadline, "the chat did not show a sign-in dialog");
        std::thread::sleep(Duration::from_millis(10));
        bridge.pump(&ui);
    }
    let agent_id = agent.as_str();
    assert!(configs.iter().any(|config| config.id.as_str() == agent_id && config.status == "login-required"));

    assert_eq!(ui.get_sign_in_title(), "Antigravity needs a sign-in");
    let detail = ui.get_sign_in_detail();
    assert!(detail.contains("on this computer"), "{detail}");
    assert!(detail.contains("Sign in with Google"), "{detail}");
    assert!(detail.contains("GEMINI_API_KEY"), "{detail}");
    assert!(detail.contains("acp --login"), "{detail}");
    ui.invoke_dismiss_connection_notice();
    assert!(ui.get_sign_in_title().is_empty());
    let controller = bridge.controller.borrow();
    assert!(controller.connector_sign_in_required(agent));
    assert!(!controller.connector_sign_in_required(other));
    assert!(transcript(&controller, thread).contains("requires sign-in"));
    assert!(!adapter.calls().contains("authenticate"), "a chat never opens the browser");
    drop(controller);
    bridge.controller.borrow_mut().shutdown();
}

#[test]
fn an_antigravity_subagent_reports_to_its_parent() {
    let adapter = Adapter::new();
    let mut controller = adapter.controller();
    let agent = adapter.connector(&mut controller, KEY);
    let parent = controller.create_thread(AgentId::OpenCode, &adapter.workspace);
    let child = controller
        .create_subagent(parent, agent, "Review", None, None)
        .expect("child");
    assert!(
        controller
            .send_subagent(child, "Review this change".into())
            .expect("send")
    );
    pump(&mut controller, |controller| {
        let parent = controller.thread(parent).expect("parent");
        parent
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .chain(parent.queue.iter().map(|entry| entry.text.as_str()))
            .any(|text| {
                text.contains("[Akerflux] Subagent update:") && text.contains("(antigravity:")
            })
    });
    assert_eq!(
        controller.thread_state(child),
        "idle",
        "{}",
        transcript(&controller, child)
    );
    assert!(adapter.calls().contains("Review this change"));
    controller.shutdown();
}

/// Antigravity steers with a second prompt, which ends the first request while
/// the turn goes on.
#[test]
fn a_second_prompt_steers_the_running_turn() {
    for (mode, steered) in [("prompt-steer", true), ("prompt-steer-refused", false)] {
        let adapter = Adapter::new();
        let mut controller = adapter.controller();
        let agent = adapter.connector(&mut controller, "");
        let setting = controller.agent_setting(agent).expect("setting");
        controller.upsert_agent_setting(AgentSetting {
            args: adapter.args(mode),
            steering: true,
            ..setting
        });
        let thread = controller.create_thread(agent, &adapter.workspace);
        assert!(controller.send(thread, "first task"));
        pump(&mut controller, |controller| {
            transcript(controller, thread).contains("working:first task")
        });
        assert!(controller.send(thread, "adjust plan"));
        let entry = controller.thread(thread).expect("thread").queue[0].id;
        assert!(controller.steer(thread, entry));
        if steered {
            pump(&mut controller, |controller| {
                transcript(controller, thread).contains("steered:adjust plan")
                    && controller.thread(thread).expect("thread").queue.is_empty()
            });
            let state = controller.thread(thread).expect("thread");
            assert!(state.completed_turns.is_empty(), "still the same turn");
            assert_eq!(controller.thread_state(thread), "running");
            assert!(controller.stop(thread));
        }
        // A refused message stays queued and becomes the next turn.
        pump(&mut controller, |controller| controller.thread_state(thread) == "idle");
        let state = controller.thread(thread).expect("thread");
        let sent = state.messages.iter().filter(|message| message.text == "adjust plan");
        assert_eq!(sent.count(), 1, "{}", transcript(&controller, thread));
        assert!(state.queue.is_empty());
        if !steered {
            assert!(transcript(&controller, thread).contains("reply:adjust plan"));
        }
        assert!(
            adapter.calls().contains("joined:first task\n\nWhen referring"),
            "hints are kept apart from the message: {}",
            adapter.calls()
        );
        controller.shutdown();
    }
}

fn card(command: &Path, args: String) -> AgentConfig {
    AgentConfig {
        id: "antigravity".into(),
        name: "Antigravity".into(),
        template: "Antigravity".into(),
        command: command.display().to_string().into(),
        args: args.into(),
        enabled: true,
        ..Default::default()
    }
}

#[test]
fn the_card_signs_in_cancels_and_switches_to_a_key() {
    i_slint_backend_testing::init_no_event_loop();
    let adapter = Adapter::new();
    let mut controller = adapter.controller();
    controller.upsert_agent_setting(AgentSetting {
        id: "antigravity".into(),
        enabled: true,
        command: FIXTURE.into(),
        args: adapter.args("google-auth-stuck"),
        ..Default::default()
    });
    let ui = AppWindow::new().expect("headless window");
    let configs = Rc::new(VecModel::from(vec![card(
        Path::new(FIXTURE),
        adapter.args("google-auth-stuck"),
    )]));
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(controller)), configs.clone());
    let row = || configs.row_data(0).expect("agent row");
    let wait = |status: &str| {
        let deadline = Instant::now() + TIMEOUT;
        while row().status != status {
            assert!(Instant::now() < deadline, "no {status}: {:?}", row());
            std::thread::sleep(Duration::from_millis(10));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
            bridge.pump(&ui);
        }
    };

    ui.invoke_agent_edited(0, "name".into(), "Google".into());
    assert_eq!(row().sign_in, "google");
    ui.invoke_agent_test(0);
    wait("login-required");
    assert!(row().detail.contains("Sign in with Google"), "{:?}", row());

    ui.invoke_agent_sign_in(0);
    assert_eq!(row().status, "signing-in");
    ui.invoke_agent_sign_in(0);
    assert_eq!(row().status, "login-required", "cancelling keeps the known sign-in status");

    let args = adapter.args("google-auth");
    ui.invoke_agent_edited(0, "args".into(), args.into());
    ui.invoke_agent_sign_in(0);
    wait("connected");
    assert!(row().detail.starts_with("Signed in."), "{:?}", row());

    ui.invoke_agent_edited(0, "env".into(), KEY.into());
    assert_eq!(row().sign_in, "api-key");
    bridge.controller.borrow_mut().shutdown();
}
