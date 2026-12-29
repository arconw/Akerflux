//! Drive the same Slint callbacks as the desktop with a separate server process.
use super::*;
use akerflux::scripts::{ScriptScope, ScriptStore};
use akerflux::ui::{
    AppBridge, AppWindow, ChatPermissionsModel, DraftSelection, IssuesModel,
    McpConnectionsModel, SetupRow, UsageLimitsModel,
};
use slint::{ComponentHandle, DataTransfer, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

struct Panel {
    ui: AppWindow,
    bridge: AppBridge,
    chat: ThreadId,
    host: Host,
    dir: tempfile::TempDir,
}

impl Panel {
    fn open(ssh: Option<&Sshd>) -> Self {
        let dir = scratch();
        let profile = dir.path().join("profile");
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        save_fixture_agent(&profile, "--mode slow-turn --quota now".into());
        ScriptStore::new(&profile)
            .add(&ScriptScope::Global, "check", "", "echo panel-output", false)
            .unwrap();
        let host = Host::start(&profile);
        let client = match ssh {
            None => local_window(&profile),
            Some(sshd) => window(ssh_route(sshd, &profile)),
        };
        Self::attach(dir, host, client, &project)
    }

    fn attach(dir: tempfile::TempDir, host: Host, mut client: Controller, project: &Path) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        let chat = client.create_thread(AgentId::OpenCode, project);
        assert!(client.select(chat));
        let ui = AppWindow::new().unwrap();
        let configs = Rc::new(VecModel::default());
        ui.set_agent_configs(ModelRc::from(configs.clone()));
        let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(client)), configs);
        bridge.refresh(&ui);
        Self { ui, bridge, chat, host, dir }
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        wait(what, || {
            self.bridge.pump(&self.ui);
            done()
        });
    }
}

#[test]
fn the_agent_tab_reads_limits_from_the_server_connector() {
    let panel = Panel::open(None);
    let limits = panel.ui.global::<UsageLimitsModel>();
    panel.ui.set_right_visible(true);
    panel.ui.set_right_tab(0);
    panel.until("the usage reading", || {
        !limits.get_reading() && (!limits.get_state().is_empty() || !limits.get_message().is_empty())
    });
    assert!(!limits.get_failed(), "{}", limits.get_message());
    assert!(limits.get_rows().row_count() > 0, "{}", limits.get_message());
}

#[test]
fn the_chat_permissions_dialog_opens_for_the_selected_chat() {
    let panel = Panel::open(None);
    let permissions = panel.ui.global::<ChatPermissionsModel>();
    permissions.invoke_open_dialog();
    assert!(permissions.get_available());
    assert!(permissions.get_open(), "{}", permissions.get_error());
    assert_eq!(permissions.get_chat_id(), panel.chat.to_string());
    assert!(permissions.get_groups().row_count() > 0);
}

#[test]
fn the_local_scripts_dialog_lists_server_scripts() {
    let panel = Panel::open(None);
    panel.ui.invoke_scripts_manage_clicked();
    assert!(panel.ui.get_scripts_error().is_empty(), "{}", panel.ui.get_scripts_error());
    assert!(panel.ui.get_manage_scripts().iter().any(|row| row.name == "check"));
}

#[test]
fn the_local_mcp_panel_has_a_registry() {
    let panel = Panel::open(None);
    let registry = panel.ui.global::<McpConnectionsModel>();
    assert!(registry.get_available(), "{}", registry.get_error());
}

#[test]
fn remote_issues_appear_in_the_window() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let panel = Panel::open(Some(&sshd));
    let project = panel.dir.path().join("project");
    let (code, result) = owner_call(&panel.host.profile, "issues.create", json!({
        "workspace": project, "title": "Server issue"
    }));
    assert_eq!(code, Some(0), "{result}");
    panel.ui.set_right_visible(true);
    panel.ui.set_right_tab(4);
    let issues = panel.ui.global::<IssuesModel>();
    panel.until("the remote issue tab", || issues.get_available());
    assert!(issues.get_rows().iter().any(|row| row.text == "Server issue"));
}

fn send_file_over_ssh(name: &str, bytes: &[u8]) {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let panel = Panel::open(Some(&sshd));
    let file = dir.path().join(name);
    std::fs::write(&file, bytes).unwrap();
    let mut data = DataTransfer::default();
    data.set_file_paths([file.clone()]);
    panel.ui.set_draft_text("Review".into());
    let end = DraftSelection { anchor: 6, cursor: 6 };
    assert!(panel.ui.invoke_drop_files(data, end) > 0);
    assert_eq!(panel.ui.get_draft_attachments().row_count(), 1);
    assert!(panel.ui.invoke_send(panel.ui.get_draft_text()), "{}", panel.ui.get_startup_notice());
    // The sent file must still be readable after the client machine disappears.
    std::fs::remove_file(file).unwrap();
    panel.until("the server copy", || {
        let control = panel.bridge.controller.borrow();
        control.thread(panel.chat).unwrap().messages.iter().any(|m| !m.attachments.is_empty())
    });
    let control = panel.bridge.controller.borrow();
    let messages = &control.thread(panel.chat).unwrap().messages;
    let item = messages.iter().find_map(|m| m.attachments.first()).unwrap();
    use akerflux::domain::AttachmentContent;
    let saved = match &item.content {
        AttachmentContent::Text(text) => text.as_bytes().to_vec(),
        AttachmentContent::File(path) => std::fs::read(path).unwrap(),
        AttachmentContent::Image(_) => panic!("a regular file became a picture"),
    };
    assert!(saved == bytes);
}

#[test]
fn an_inline_text_file_survives_the_ssh_client() {
    send_file_over_ssh("test notes.txt", b"sample attachment");
}

#[test]
fn a_binary_file_survives_the_ssh_client() {
    send_file_over_ssh("data.bin", &[0, 0xff, 1, 2]);
}

#[test]
fn the_window_diff_timer_does_not_postpone_reconnection() {
    let Panel { ui, bridge, chat, host, dir } = Panel::open(None);
    drop(host);
    wait("the lost socket", || {
        bridge.pump(&ui);
        bridge.controller.borrow().remote_lost().is_some()
    });
    let _host = Host::start(&dir.path().join("profile"));
    // Run the desktop's sync_diff_contents and poll in their actual order.
    wait("the window reconnecting after a server restart", || {
        bridge.pump(&ui);
        bridge.controller.borrow().remote_lost().is_none()
    });
    assert!(bridge.controller.borrow_mut().rename(chat, "connected again"));
}

#[test]
#[ignore = "requires bubblewrap with user namespaces and a private sshd"]
fn an_ssh_window_uses_workspaces_that_exist_only_on_the_server() {
    // Loopback SSH normally lets a broken window read the server's files locally.
    let dir = scratch();
    let sshd = Sshd::start(dir.path()).expect("private sshd");
    let profile = dir.path().join("profile");
    let backing = dir.path().join("backing");
    let mount = dir.path().join("mount");
    std::fs::create_dir(&mount).unwrap();
    for folder in ["one", "two"] {
        std::fs::create_dir_all(backing.join(folder)).unwrap();
    }
    save_fixture_agent(&profile, "--mode slow-turn".into());
    ScriptStore::new(&profile)
        .add(&ScriptScope::Global, "check", "", "echo done", false)
        .unwrap();
    let child = crate::support::isolated_command("bwrap")
        .args(["--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .arg("--bind").arg(dir.path()).arg(dir.path())
        .arg("--bind").arg(&backing).arg(&mount)
        .arg("--").arg(AKERFLUX).arg("--profile").arg(&profile)
        .args(["host", "start"])
        .spawn().unwrap();
    let host = Host { child, profile: profile.clone() };
    wait("the isolated server", || profile.join("host.sock").exists());
    let client = window(ssh_route(&sshd, &profile));
    let first = mount.join("one");
    let second = mount.join("two");
    assert!(!first.exists() && !second.exists());
    let panel = Panel::attach(dir, host, client, &first);
    panel.until("the global script sent by the server", || {
        panel.ui.get_manage_scripts().iter().any(|row| row.name == "check")
    });
    let runnable = panel.ui.get_scripts_available();
    let index = panel.ui.get_agents().iter().position(|name| name == "OpenCode").unwrap();
    panel.ui.invoke_new_thread();
    panel.ui.set_new_thread_agent_index(index as i32);
    panel.ui.set_new_thread_workspace(second.display().to_string().into());
    panel.ui.invoke_new_thread_submit();
    let error = panel.ui.get_new_thread_error();
    let mut controller = panel.bridge.controller.borrow_mut();
    // Independently confirm that the same server accepts the path directly.
    if !error.is_empty() {
        let id = controller.create_thread(AgentId::OpenCode, &second);
        controller.connect(id).unwrap();
    }
    let id = controller.selection().unwrap();
    assert_eq!(controller.thread(id).unwrap().workspace, second);
    assert!(runnable && error.is_empty(), "Run available = {runnable}, new chat error = {error}");
}

#[test]
fn a_background_window_shows_changes_when_focused_again() {
    use slint::platform::WindowEvent;
    let panel = Panel::open(None);
    let mut writer = local_window(&panel.host.profile);
    pump(&mut writer, "the selected chat", |c| c.thread(panel.chat).is_some());
    let active = |value| panel.ui.window().dispatch_event(WindowEvent::WindowActiveChanged(value));
    let ticks = |count| {
        for _ in 0..count {
            std::thread::sleep(Duration::from_millis(45));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(45));
        }
    };
    active(false);
    ticks(16);
    assert!(writer.rename(panel.chat, "Renamed in another window"));
    ticks(12);
    active(true);
    ticks(12);
    let controller = panel.bridge.controller.borrow();
    let thread = controller.thread(panel.chat).unwrap();
    assert_eq!(thread.title, "Renamed in another window");
    assert_eq!(panel.ui.get_threads().row_data(0).unwrap().title.as_str(), thread.title);
}

#[test]
fn saved_roles_and_removed_aliases_show_at_once() {
    use akerflux::aliases::{Alias, AliasStore, AliasValue, Audience};
    use akerflux::ui::{MarkdownSelection, ProjectSettingsModel};
    let dir = scratch();
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    save_fixture_agent(&profile, "--mode config".into());
    let mut aliases = AliasStore::open(&profile.join("p")).unwrap();
    for (name, value) in [
        ("check", AliasValue::Command { command: "echo checking".into() }),
        ("notes", AliasValue::Path { path: project.join("notes.txt") }),
    ] {
        let alias = Alias { name: name.into(), value, audience: Audience::Project, owner: None, set_at: 1, project: project.clone() };
        aliases.set(alias, &[]).unwrap();
    }
    let sshd = Sshd::start(dir.path());
    let host = Host::start(&profile);
    let client = match &sshd {
        Some(sshd) => window(ssh_route(sshd, &profile)),
        None => local_window(&profile),
    };
    let panel = Panel::attach(dir, host, client, &project);
    let m = panel.ui.global::<ProjectSettingsModel>();
    let open_roles = || {
        assert!(panel.ui.global::<MarkdownSelection>()
            .invoke_open_file_link("akerflux-settings:project/roles".into()));
        assert!(m.get_open());
        assert_eq!(m.get_tab(), 4);
        assert_eq!(m.get_path(), project.to_str().unwrap());
        assert_eq!(m.get_error(), "");
    };
    open_roles();
    m.invoke_edit("".into());
    m.set_name("dev".into());
    m.set_setups(ModelRc::new(VecModel::from(vec![SetupRow { connector: "opencode".into(), ..Default::default() }])));
    m.set_content("Test changes.".into());
    m.invoke_save();
    assert_eq!(m.get_error(), "");
    assert_eq!(m.get_items().row_count(), 1, "the saved role is listed");
    m.invoke_add_group();
    m.set_name("review".into());
    m.set_members("dev, dev".into());
    m.set_content("Review together.".into());
    m.invoke_save();
    assert_eq!(m.get_error(), "");
    m.set_open(false);
    open_roles();
    assert_eq!(m.get_items().row_count(), 1, "the saved role is listed");
    assert_eq!(m.get_role_groups().row_count(), 1, "the saved group is listed");

    m.invoke_select_tab(3);
    panel.until("both aliases", || m.get_items().row_count() == 2);
    m.invoke_remove("0:notes".into());
    assert_eq!(m.get_error(), "");
    assert_eq!(m.get_items().row_count(), 1, "the removed alias is gone");
    m.invoke_remove("*".into());
    assert_eq!(m.get_items().row_count(), 0);
    let mut reader = local_window(&panel.host.profile);
    pump(&mut reader, "the server's aliases", |c| c.aliases().all().is_empty());
    assert!(panel.ui.global::<MarkdownSelection>()
        .invoke_open_file_link("akerflux-settings:global/mcp".into()));
    assert!(panel.ui.get_settings_open());
    assert_eq!(panel.ui.get_settings_page(), 5);
    assert!(!m.get_open());
}
