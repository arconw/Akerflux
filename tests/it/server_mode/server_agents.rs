//! Connector checks, program lookup and commit messages of an SSH window run
//! on the server, where the chats and their agents are.
use super::*;
use akerflux::agents::CheckSummary;
use akerflux::desktop_sync::{Call, Candidate, call_as};

fn ssh_window(sshd: &Sshd, profile: &Path) -> Controller {
    let mut client = window(Route::Ssh(SshTarget {
        host: "aftest".into(),
        program: AKERFLUX.into(),
        profile: profile.display().to_string(),
        ssh: sshd.ssh(),
    }));
    pump(&mut client, "the server greeting", |c| c.remote_hello().is_some());
    client
}

#[test]
fn an_ssh_window_finds_and_checks_connectors_on_the_server() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    save_fixture_agent(&profile, String::new());
    let _host = Host::start(&profile);
    let client = ssh_window(&sshd, &profile);
    let calls = client.ssh_calls().expect("an SSH window calls its server");

    assert_eq!(client.server_resolve(FIXTURE), Some(PathBuf::from(FIXTURE)));
    assert_eq!(client.server_resolve("akerflux-no-such-program"), None);

    let call = Call::ConnectorCheck { command: FIXTURE.into(), args: String::new(), env: String::new(), sign_in: false };
    let check = call_as::<Result<CheckSummary, String>>(&*calls, call).unwrap().unwrap();
    assert!(check.protocol_version > 0);
    let call = Call::ConnectorCheck {
        command: "/akerflux/no/such/adapter".into(),
        args: String::new(),
        env: String::new(),
        sign_in: false,
    };
    assert!(call_as::<Result<CheckSummary, String>>(&*calls, call).unwrap().is_err());

    let fixture = Path::new(FIXTURE);
    let call = Call::ConnectorCandidates {
        adapter: fixture.file_name().unwrap().to_str().unwrap().into(),
        extra: vec![fixture.parent().unwrap().to_owned()],
        managed: Some(fixture.to_owned()),
    };
    let found = call_as::<Vec<Candidate>>(&*calls, call).unwrap();
    let candidate = found.iter().find(|candidate| candidate.path == fixture).expect("the adapter on the server");
    assert!(candidate.managed);
}

#[test]
fn an_ssh_window_gets_a_commit_message_from_the_server_agent() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(&project).status().unwrap().success());
    std::fs::write(project.join("notes.txt"), "a change").unwrap();
    save_fixture_agent(&profile, String::new());
    let _host = Host::start(&profile);
    let client = ssh_window(&sshd, &profile);
    let calls = client.ssh_calls().unwrap();
    let call = Call::SuggestCommit { agent: AgentId::OpenCode, workspace: project };
    let message = call_as::<Result<String, String>>(&*calls, call).unwrap();
    assert!(message.is_ok_and(|message| !message.trim().is_empty()));
}

#[test]
fn adapter_update_actions_of_a_window_reach_the_server() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let _host = Host::start(&profile);
    let mut client = window(Route::Local(Profile::new(&profile)));
    pump(&mut client, "the server greeting", |c| c.remote_hello().is_some());
    // No release source answers here; the server's view still comes through.
    client.refresh_adapter_updates();
    client.dismiss_adapter_updates();
    client.cancel_adapter_updates();
    client.download_adapter_updates();
    pump(&mut client, "the update view of the server", |c| !c.adapter_update_view().open);
    assert!(client.remote_lost().is_none());
}

#[test]
fn an_ssh_window_names_the_server_when_the_adapter_exits_signed_out() {
    use akerflux::ui::{AppBridge, AppWindow};
    use slint::{ModelRc, VecModel};
    use std::{cell::RefCell, rc::Rc};

    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let mut state = PersistedState::empty(UiSettings::default());
    state.agents.agents.push(AgentSetting {
        id: "codex".into(),
        enabled: true,
        command: FIXTURE.into(),
        args: "--mode signed-out-exit".into(),
        ..Default::default()
    });
    Store::new(profile.join("state.json")).save(&state).unwrap();
    let _host = Host::start(&profile);
    let mut client = ssh_window(&sshd, &profile);
    let thread = client.create_thread(AgentId::Codex, dir.path());
    client.connect(thread).unwrap();
    pump(&mut client, "the sign-in failure", |client| {
        client.chat_sign_in_required(thread) == Some(AgentId::Codex)
    });

    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let configs = Rc::new(VecModel::default());
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(client)), configs.clone());
    bridge.refresh(&ui);
    assert_eq!(ui.get_sign_in_title(), "Codex needs a sign-in");
    assert!(ui.get_sign_in_detail().contains("on the server aftest"));
    assert!(ui.get_sign_in_detail().contains("codex login"));
    assert!(!has_text(&bridge.controller.borrow(), thread, "private-context"));
    assert!(bridge.controller.borrow().connector_sign_in_required(AgentId::Codex));
    ui.invoke_dismiss_connection_notice();
    assert!(ui.get_sign_in_title().is_empty());
}
