//! Exercise an isolated test installation through the same SSH routes as a window.
//! Run just this ignored test in a fresh process. WindowServer is process-wide.
use super::*;
use akerflux::desktop_sync::{self, Call, WindowServer, call_as};
use akerflux::ui::{AppBridge, AppWindow, GitPanelModel, IssuesModel, ProjectSettingsModel, SetupRow};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::fs;

struct Lab {
    root: String,
    host: String,
    dir: String,
    project: PathBuf,
    route: Route,
}

impl Lab {
    fn run(&self, script: &str, input: &[u8]) -> String {
        use std::io::Write;
        let mut ssh = Command::new("ssh")
            .args(["-oBatchMode=yes", "--", &self.host])
            .arg(format!("set -eu; cd {}; export HOME=$PWD/home GIT_CONFIG_NOSYSTEM=1; {script}", self.root))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        ssh.stdin.take().unwrap().write_all(input).unwrap();
        let data = ssh.wait_with_output().unwrap();
        assert!(data.status.success(), "remote fixture command failed: {script}");
        String::from_utf8(data.stdout).unwrap().trim().to_owned()
    }

    fn git(&self, cmd: &str) -> String {
        self.run(&format!("cd {}/project; {cmd}", self.dir), &[])
    }

    fn open(case: &str) -> Self {
        let root = std::env::var("AF21_ROOT").unwrap();
        let suffix = root.strip_prefix("/tmp/afcheck21.").unwrap();
        assert!(suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert!(case.bytes().all(|b| b.is_ascii_lowercase()));
        let host = std::env::var("AF21_HOST").unwrap();
        let dir = format!("{root}/{case}{}", std::process::id());
        let project = PathBuf::from(&dir).join("project");
        let target = ServerTarget {
            host: host.clone(),
            program: format!("{root}/af-test"),
            profile: format!("{dir}/p"),
            ssh: vec!["ssh".into(), "-oBatchMode=yes".into()],
            wsl: false,
        };
        let route = Route::Remote(target);
        let lab = Self { root, host, dir, project, route };
        let mut state = PersistedState::empty(UiSettings::default());
        let args = if case == "content" { "--mode paced" } else { "--mode config" };
        state.agents = AgentSettings {
            agents: vec![AgentSetting {
                id: "opencode".into(), enabled: true, command: format!("{}/fixture", lab.root),
                args: args.into(), ..Default::default()
            }],
            ..Default::default()
        };
        if case == "reopen" {
            use akerflux::domain::{Message, MessageKind, Thread};
            let id = state.ids.thread();
            let mut t = Thread::new(id, "Saved", &lab.project, AgentId::OpenCode);
            t.messages.push(Message::new(state.ids.message(), None, MessageKind::Thinking, "reasoning".into()));
            t.messages.push(Message::new(state.ids.message(), None, MessageKind::Agent, "answer".into()));
            state.selection = Some(id);
            state.threads.push(t);
        }
        let scratch = scratch();
        let file = scratch.path().join("state.json");
        Store::new(file.clone()).save(&state).unwrap();
        lab.run(&format!("test -x ./af-test; mkdir {0}; cd {0}; mkdir p other; cat > p/state.json;
            git init -q -b trunk project; cd project; git config user.name Tester;
            git config user.email test@example.invalid; printf 'first\\nsecond\\nthird\\n' > notes.txt;
            echo 'printf executed > ran' > 'run me.sh'; git add .; git commit -qm base", lab.dir),
            &fs::read(file).unwrap());
        lab
    }

    fn client(&self) -> Controller {
        let mut c = window(self.route.clone());
        pump(&mut c, "hello", |c| c.remote_hello().is_some());
        assert_eq!(c.remote_hello().unwrap().profile, Path::new(&self.dir).join("p"));
        c
    }

    fn panel(&self) -> (AppWindow, AppBridge, ThreadId) {
        match std::env::var("AF21_CASE").unwrap().as_str() {
            "clipboard" => slint::BackendSelector::new().backend_name("winit".into()).select().unwrap(),
            "scripts" | "inactive" | "active" => i_slint_backend_testing::init_integration_test_with_system_time(),
            _ => i_slint_backend_testing::init_no_event_loop(),
        }
        let mut c = self.client();
        let ssh = vec!["ssh".to_owned(), "-oBatchMode=yes".into(), self.host.clone()];
        let target = ServerTarget { host: self.host.clone(), ssh: ssh[..ssh.len() - 1].to_vec(), ..ServerTarget::default() };
        desktop_sync::set_window_server(WindowServer {
            calls: c.ssh_calls().unwrap(), target: Some(target.clone()), label: self.host.clone(),
        });
        c.set_remote_target(target);
        c.set_voice_roots(Path::new(&std::env::var("HOME").unwrap()));
        let id = if std::env::var("AF21_CASE").unwrap() == "reopen" {
            pump(&mut c, "saved selection", |c| c.selection().is_some());
            c.selection().unwrap()
        } else {
            let id = c.create_thread(AgentId::OpenCode, &self.project);
            assert!(c.select(id));
            id
        };
        let ui = AppWindow::new().unwrap();
        let configs = Rc::new(VecModel::default());
        ui.set_agent_configs(ModelRc::from(configs.clone()));
        let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(c)), configs);
        ui.window().set_size(slint::LogicalSize::new(1480.0, 900.0));
        ui.show().unwrap();
        bridge.refresh(&ui);
        until(&ui, &bridge, "connector list", || ui.get_agent_configs().row_count() > 0);
        (ui, bridge, id)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        // This profile was created by this test, on the separate test installation.
        let _ = Command::new("ssh").args(["-oBatchMode=yes", "--", &self.host])
            .arg(format!("{}/af-test --profile {}/p --owner host stop --wait", self.root, self.dir))
            .stdout(Stdio::null()).status();
    }
}

fn until(ui: &AppWindow, bridge: &AppBridge, label: &str, mut done: impl FnMut() -> bool) {
    wait(label, || {
        bridge.pump(ui);
        done()
    });
}

#[test]
#[ignore = "isolated SSH installation, disposable HOME and clipboard, one case per process"]
fn through_ssh() {
    let Ok(case) = std::env::var("AF21_CASE") else {
        eprintln!("Run this probe through the isolated SSH test harness.");
        return;
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(home.file_name().unwrap(), case.as_str());
    assert!(home.parent().unwrap().to_str().unwrap().starts_with("/tmp/as21."));
    if case == "banner" {
        return an_individual_update_stays_on_the_connector_card_over_ssh();
    }
    let lab = Lab::open(&case);
    eprintln!("checking {case} in {}", lab.dir);
    match case.as_str() {
        "git" => repository(&lab),
        "session" => session(&lab),
        "files" => files(&lab),
        "issues" => issues(&lab),
        "storage" => storage(&lab),
        "scoped" => scoped(&lab),
        "scripts" => scripts(&lab),
        "connections" => connections(&lab),
        "signin" => signin(&lab),
        "aliases" => aliases(&lab),
        "worktrees" => worktrees(&lab),
        "sidebar" => sidebar(&lab),
        "drag" => drag(&lab),
        "clipboard" => clipboard(&lab),
        "voice" => voice(&lab),
        "content" => content(&lab),
        "reopen" => reopen(&lab),
        "upload" => upload(&lab),
        "active" | "inactive" => background(&lab, case == "active"),
        _ => panic!("unknown case"),
    }
}

fn session(lab: &Lab) {
    use akerflux::app::{ConfigControl, ConfigSelection};
    let (ui, bridge, id) = lab.panel();
    until(&ui, &bridge, "config", || ui.get_config_options().row_count() > 0);
    for (name, value) in [("model", "gpt-5"), ("thought_level", "low")] {
        assert!(bridge.controller.borrow_mut().configure(id, name, ConfigSelection::Value(value.into())));
        until(&ui, &bridge, name, || {
            bridge.controller.borrow().session_config(id).options.into_iter().any(|o|
                o.id == name && matches!(o.control, ConfigControl::Select { current, .. } if current == value))
        });
    }
    assert!(bridge.controller.borrow_mut().configure(id, "fast", ConfigSelection::Boolean(true)));
    let mut other = lab.client();
    pump(&mut other, "second window has options", |c| {
        let options = c.session_config(id).options;
        options.iter().any(|o| o.id == "fast" && matches!(o.control, ConfigControl::Boolean { current: true }))
            && options.iter().any(|o| o.id == "model" && matches!(&o.control, ConfigControl::Select { current, .. } if current == "gpt-5"))
    });
}

fn repository(lab: &Lab) {
    use akerflux::git_panel::{Repository, Action::*, Operation};
    let client = lab.client();
    let repo = Repository::open_via(&lab.project, client.ssh_calls()).unwrap();
    let snap = || repo.snapshot().unwrap();
    let execute = |action| eprintln!("git {}", repo.execute(action).unwrap());
    let commit = |message: &str, amend| execute(Commit { message: message.into(), amend, all: true, push: false });
    let base = snap().head.unwrap();
    let file = repo.commit_files(&base).unwrap().remove(0);
    assert!(!repo.commit_diff(&base, &file).unwrap().lines.is_empty());
    lab.git("echo modified >> notes.txt; echo test > untracked");
    execute(Stage(snap().files[0].clone()));
    assert_eq!(snap().staged_count, 1);
    execute(StageAll);
    assert_eq!(snap().staged_count, 2);
    execute(Unstage(snap().files[0].clone()));
    execute(UnstageAll);
    execute(Stash);
    assert!(snap().files.is_empty());
    execute(ApplyStash);
    assert_eq!(snap().files.len(), 2);
    execute(DiscardSelected(snap().files));
    lab.git("echo change >> notes.txt");
    execute(Discard(snap().files[0].clone()));
    lab.git("echo change >> notes.txt");
    execute(DiscardAll(snap().files));
    assert!(snap().files.is_empty());
    execute(NewBranch { name: "topic".into(), from: Some(base.clone()) });
    lab.git("echo feature > feature");
    commit("feature", false);
    commit("amended", true);
    assert_eq!(snap().commits[0].title, "amended");
    let topic = snap().head.unwrap();
    execute(Checkout("trunk".into()));
    execute(CherryPick(topic.clone()));
    execute(Revert(snap().head.unwrap()));
    let ids = snap().commits.iter().take(2).map(|c| c.id.clone()).collect();
    execute(Squash { ids, message: "combined".into() });
    execute(Reset(base.clone()));
    lab.git("echo trunk >> notes.txt");
    commit("trunk", false);
    execute(Merge("topic".into()));
    execute(Checkout("topic".into()));
    execute(Rebase("trunk".into()));
    execute(NewBranch { name: "other".into(), from: Some(base) });
    lab.git("echo conflict >> notes.txt");
    commit("conflict", false);
    for abort in [true, false] {
        assert!(repo.execute(Merge("trunk".into())).is_err());
        assert_eq!(snap().operation, Some(Operation::Merge));
        if abort {
            execute(Abort(Operation::Merge));
        } else {
            lab.git("echo resolved > notes.txt");
            execute(StageAll);
            execute(Continue(Operation::Merge));
        }
    }
    lab.git("git clone -q . ../source; git remote add origin ../source; cd ../source;
        echo incoming > incoming; git add .; git -c user.name=Tester -c user.email=test@example.invalid commit -qm incoming");
    execute(Fetch);
    lab.git("git branch --set-upstream-to origin/other");
    execute(Pull);
    assert_eq!(snap().commits[0].title, "incoming");

    // The test installation intercepts these actions. No upstream accepts writes.
    lab.git("test -x ../../bin/git; git remote set-url --push origin /dev/null");
    execute(Push);
    execute(Sync);
    lab.git("echo local > local");
    execute(Commit { message: "local".into(), amend: false, all: true, push: true });
    assert_eq!(lab.git("wc -l < .git/intercepted"), "3");
    assert_eq!(lab.git("git -C ../source log -1 --format=%s"), "incoming");
}

fn marker(name: &str) -> String {
    let path = PathBuf::from(std::env::var("HOME").unwrap()).join(name);
    wait("an external action", || fs::metadata(&path).is_ok_and(|m| m.len()>0));
    fs::read_to_string(path).unwrap()
}

fn files(lab: &Lab) {
    use akerflux::ui::MarkdownSelection;
    let (ui, bridge, _) = lab.panel();
    let git = ui.global::<GitPanelModel>();
    assert!(ui.global::<MarkdownSelection>().invoke_open_file_link(format!("{}/notes.txt:2", lab.project.display()).into()));
    until(&ui, &bridge, "line two of server file", || git.get_diff_link_location().ends_with("notes.txt:2"));
    assert_eq!(git.get_diff_source_files().row_count(), 1);
    let action = |name: &str| {
        git.invoke_diff_browser_action(name.into(), "run me.sh".into());
        assert_eq!(git.get_diff_context_error(), "");
    };
    action("menu");
    assert!(git.get_diff_context_runnable());
    action("open");
    let copy = marker("opened");
    assert!(fs::read_to_string(copy.trim()).unwrap().contains("printf executed"));
    action("reveal");
    let term = marker("terminal");
    assert!(term.contains("ssh -t") && term.contains(lab.project.to_str().unwrap()), "{term}");
    action("external");
    wait("external terminal", || marker("terminal").contains("run me.sh"));
    assert_eq!(lab.git("cat ran"), "executed");
}

fn issues(lab: &Lab) {
    let (ui, bridge, _) = lab.panel();
    bridge.controller.borrow_mut().change_issues(|store| store.configure(&lab.project, Some(true), None, true)).unwrap();
    let change = akerflux::issues::Change { title: Some("Review".into()), ..Default::default() };
    bridge.controller.borrow_mut().change_issues(|store| store.create(&lab.project, &change)).unwrap();
    ui.set_right_tab(4);
    let m = ui.global::<IssuesModel>();
    until(&ui, &bridge, "issue tab", || m.get_available());
    m.invoke_open_issue(1);
    m.set_answer("File attached".into());
    let dir = scratch();
    let file = dir.path().join("from window.dat");
    fs::write(&file, [0, 0xff, 2, 4]).unwrap();
    let mut drop = slint::DataTransfer::default();
    drop.set_file_paths([file.clone()]);
    assert!(m.invoke_drop_answer_files(drop));
    m.invoke_send_answer();
    assert_eq!(m.get_problem(), "");
    fs::remove_file(file).unwrap();
    let reader = lab.client();
    let details = reader.issues().read(&lab.project, 1).unwrap();
    assert!(details.entries.last().unwrap().text.contains("from window.dat"));
    let file = details.folder.join("files/reply-1-from window.dat");
    assert_eq!(akerflux::server_files::read_all(&file, 128).unwrap(), [0, 0xff, 2, 4]);
    m.invoke_close(false);
    m.invoke_open_issue(1);
    assert_eq!(m.get_replies().row_count(), 1);
}

fn storage(lab: &Lab) {
    let (ui, bridge, _) = lab.panel();
    let m = ui.global::<ProjectSettingsModel>();
    m.invoke_open_scope(lab.project.to_str().unwrap().into());
    m.invoke_select_tab(4);
    m.invoke_edit("".into());
    m.set_name("dev".into());
    m.set_setups(ModelRc::new(VecModel::from(vec![SetupRow { connector: "opencode".into(), ..Default::default() }])));
    m.set_content("Test changes.".into());
    m.invoke_save();
    assert_eq!(m.get_error(), "");
    let after_role = m.get_items().row_count();
    eprintln!("after role {after_role}, fresh server view {:?}", lab.client().project_contents(&lab.project).roles);
    m.invoke_add_group();
    m.set_name("review".into());
    m.set_members("dev, dev".into());
    m.set_content("Review together.".into());
    m.invoke_save();
    assert_eq!(m.get_error(), "");
    let after_group = m.get_role_groups().row_count();
    eprintln!("after group {after_group}");
    m.invoke_select_tab(5);
    m.invoke_edit("".into());
    m.set_content("Verify tests.".into());
    m.invoke_save();
    assert_eq!(m.get_error(), "");
    assert_eq!(m.get_items().row_count(), 1);
    let contents = lab.client().project_contents(&lab.project);
    assert!(contents.role("dev").is_some() && contents.group("review").is_some());
    assert_eq!(contents.notes[0].text, "Verify tests.");
    m.invoke_remove("Verify tests.".into());
    assert_eq!(m.get_items().row_count(), 0);
    lab.git("mkdir -p .akerflux/roles; printf '%s\\n' '---' 'connector: opencode' '---' 'Shared rules' > .akerflux/roles/team.md");
    m.invoke_select_tab(6);
    m.invoke_allow_shared(true);
    assert!(m.get_shared_allowed(), "{}", m.get_error());
    m.invoke_edit("roles/team.md".into());
    assert!(m.get_content().contains("Shared rules"), "{}", m.get_error());
    m.invoke_save();
    assert_eq!(m.get_items().row_data(0).unwrap().description, "In use");
    bridge.pump(&ui);
    assert_eq!((after_role, after_group), (1, 1));
}

fn scripts(lab: &Lab) {
    use akerflux::scripts::{ScriptScope, ScriptStore};
    use akerflux::ui::ScriptOutputModel;
    let (ui, bridge, _) = lab.panel();
    let scripts = ScriptStore::remote(bridge.controller.borrow().ssh_calls().unwrap());
    scripts.add(&ScriptScope::Global, "large", "", "echo start; printf '%070000d' 0; echo end", false).unwrap();
    scripts.add(&ScriptScope::Global, "slow", "", "echo ready; sleep 40", false).unwrap();
    let model = ui.global::<ScriptOutputModel>();
    ui.invoke_scripts_manage_clicked();
    until(&ui, &bridge, "scripts", || ui.get_scripts_available());
    ui.invoke_scripts_run_script("global".into(), "".into(), "large".into());
    until(&ui, &bridge, "log tail", || model.get_status()=="Succeeded" && model.get_earlier());
    assert!(model.get_text().contains("end"));
    model.invoke_pause_tail();
    assert!(!model.get_latest());
    model.invoke_go_earlier();
    assert!(!model.get_latest());
    model.invoke_go_latest();
    assert!(model.get_text().contains("end"));
    model.invoke_copy_output();
    slint::Timer::single_shot(Duration::from_secs(2), || slint::quit_event_loop().unwrap());
    slint::run_event_loop().unwrap();
    let clipboard = i_slint_core::window::WindowInner::from_pub(ui.window()).context().platform();
    let log = clipboard.clipboard_text(i_slint_core::platform::Clipboard::DefaultClipboard).unwrap();
    assert!(log.starts_with("start") && log.contains("end") && log.len()>70000);
    eprintln!("copied {} bytes", log.len());
    model.invoke_open_log();
    assert!(fs::read_to_string(marker("opened").trim()).unwrap().contains("start"));
    let long = model.get_id();
    model.invoke_close();
    ui.invoke_scripts_run_script("global".into(), "".into(), "slow".into());
    until(&ui, &bridge, "live log", || model.get_running() && model.get_text().contains("ready"));
    model.invoke_stop();
    until(&ui, &bridge, "stopped", || model.get_status()=="Stopped");
    model.invoke_ask_output();
    assert!(ui.get_draft_text().contains("ready"), "{}", model.get_error());
    ui.set_draft_text("".into());
    model.invoke_open(long);
    model.invoke_ask_output();
    assert!(ui.get_draft_text().contains("Script: large"), "{}", model.get_error());
    assert_eq!(ui.get_draft_attachments().row_count(), 1);
    assert!(ui.invoke_send(ui.get_draft_text()), "{}", ui.get_startup_notice());
}

fn connections(lab: &Lab) {
    use akerflux::store::PeerSendPolicy;
    let (ui, bridge, _) = lab.panel();
    assert!(ui.invoke_connector_added("opencode".into(), "Separate".into()));
    let row = ui.get_agent_configs().iter().position(|a| a.name == "Separate").unwrap() as i32;
    let added = ui.get_agent_configs().row_data(row as usize).unwrap();
    let id = AgentId::parse(&added.id).unwrap();
    let fixture = format!("{}/fixture", lab.root);
    for (field, value) in [
        ("command", fixture.as_str()), ("args", "--mode config"), ("env","SAMPLE=only"),
        ("name","Renamed"), ("enabled","1"), ("default-mode","code"), ("steering","1"),
    ] {
        ui.invoke_agent_edited(row, field.into(), value.into());
    }
    let mut entry = bridge.controller.borrow().agent_setting(id).unwrap();
    assert!(entry.enabled && entry.steering);
    assert_eq!((&entry.command, entry.args.as_str(), entry.name.as_str()), (&fixture, "--mode config", "Renamed"));
    entry.archived = true;
    entry.peer_send = PeerSendPolicy::Approval;
    bridge.controller.borrow_mut().upsert_agent_setting(entry.clone());
    let mut reader = lab.client();
    pump(&mut reader, "archived connector", |c| c.agent_setting(id).as_ref() == Some(&entry));
    assert!(!entry.is_enabled());
    bridge.refresh(&ui);
    ui.invoke_agent_edited(row, "enabled".into(), "1".into());
    pump(&mut reader, "enabled again", |c| c.agent_setting(id).is_some_and(|s| s.is_enabled()));
    ui.invoke_connector_removed(row);
    pump(&mut reader, "connector removed", |c| c.agent_settings().get(id).is_none());
}

fn signin(lab: &Lab) {
    let c = lab.client();
    let calls = c.ssh_calls().unwrap();
    let request = Call::ConnectorCheck {
        command: format!("{}/fixture",lab.root),
        args: format!("--mode google-auth --saved-login {}/login --marker-file {}/events", lab.dir, lab.dir),
        env: String::new(), sign_in: true, agent: None,
    };
    let reply: Result<akerflux::agents::CheckSummary, String> = call_as(&*calls,request).unwrap();
    assert!(reply.unwrap().protocol_version > 0);
    assert!(lab.git("test -f ../login && cat ../events").contains("authenticate oauth-personal"));
}

fn project_record(lab: &Lab, file: &str, data: serde_json::Value) {
    lab.git("mkdir -p ../p/p/project; printf '\"%s\"' \"$PWD\" > ../p/p/project/project.json");
    lab.run(&format!("cat > {}/p/p/project/{file}", lab.dir), &serde_json::to_vec(&data).unwrap());
}

fn aliases(lab: &Lab) {
    use akerflux::aliases::{Alias, AliasValue, Audience};
    let entries = [("check", AliasValue::Command { command: "echo checking".into() }),
        ("notes", AliasValue::Path { path: lab.project.join("notes.txt") })]
        .into_iter().map(|(name, value)| Alias { name: name.into(), value, audience: Audience::Project,
            owner: None, set_at: 1, project: lab.project.clone() }).collect::<Vec<_>>();
    project_record(lab, "aliases.json", json!(entries));
    let (ui, bridge, _) = lab.panel();
    let m = ui.global::<ProjectSettingsModel>();
    m.invoke_open_scope(lab.project.to_str().unwrap().into());
    m.invoke_select_tab(3);
    until(&ui, &bridge, "aliases", || m.get_items().row_count() == 2);
    m.invoke_remove("0:notes".into());
    assert_eq!(m.get_error(), "");
    let after_one = m.get_items().row_count();
    let mut reader = lab.client();
    pump(&mut reader, "first alias removed on server", |c| c.aliases().all().len()==1);
    m.invoke_remove("*".into());
    let after_all = m.get_items().row_count();
    let deadline = Instant::now()+Duration::from_secs(2);
    while Instant::now()<deadline { bridge.pump(&ui); std::thread::sleep(Duration::from_millis(50)); }
    let final_count = m.get_items().row_count();
    eprintln!("after one {after_one}, after all {after_all}, after 2 seconds {final_count}");
    assert_eq!(lab.git("cat ../p/p/project/aliases.json"), "[]");
    assert_eq!((after_one, after_all, final_count), (1, 0, 0));
}

fn worktrees(lab: &Lab) {
    project_record(lab, "worktrees.json", json!([{
        "name":"topic", "chat":99, "source":lab.project,"base":"trunk","created":true
    }]));
    lab.git("git worktree add -q -b topic ../p/p/project/w/topic; cd ../p/p/project/w/topic;
        echo target/ > .gitignore; git add .; git commit -qm unmerged;
        mkdir target; echo test > target/log; echo 'Signature: 8a477f597d28d172789f06886806bc55' > target/CACHEDIR.TAG; touch -d '25 days ago' target/* target");
    let (ui, bridge, _) = lab.panel();
    let m = ui.global::<ProjectSettingsModel>();
    m.invoke_open_scope(lab.project.to_str().unwrap().into());
    m.invoke_select_tab(7);
    m.invoke_select_git_section(true);
    m.invoke_protect_main(true);
    assert!(m.get_main_read_only(), "{}", m.get_error());
    m.invoke_clean_builds(false);
    until(&ui, &bridge, "list build folder", || {
        m.invoke_refresh_worktrees();
        !m.get_builds_size().is_empty()
    });
    eprintln!("before cleanup {}", m.get_builds_text());
    m.invoke_clean_builds(true);
    until(&ui, &bridge, "cleanup", || {
        m.invoke_refresh_worktrees();
        m.get_builds_text().contains("deleted")
    });
    lab.git("test ! -e ../p/p/project/w/topic/target");
    m.invoke_edit("topic".into());
    let label = m.get_items().row_data(0).unwrap().description;
    eprintln!("worktree: {label}, prompt {}", m.get_content());
    if !m.get_content().contains("lose 1 commit") {
        m.invoke_remove("topic".into());
        std::thread::sleep(Duration::from_secs(2));
        m.invoke_refresh_worktrees();
        lab.git("test -d ../p/p/project/w/topic");
        let params = json!({"workspace": lab.project});
        eprintln!("server after unconfirmed remove: {}", lab.run(
            &format!("./af-test --profile {}/p --owner --json call worktrees.list '{params}'", lab.dir), &[]));
    }
    assert_eq!(label, "1 commit not merged");
    assert!(m.get_content().contains("lose 1 commit"));
}

fn drag(lab: &Lab) {
    use akerflux::app::DropSpot;
    let mut c = lab.client();
    let a = c.create_thread(AgentId::OpenCode, &lab.project);
    let b = c.create_thread(AgentId::OpenCode, &lab.project);
    assert!(c.move_thread(a, DropSpot::Before(b)).unwrap());
    assert_eq!(c.threads()[0].id, a);
    assert!(c.move_thread(a, DropSpot::Under(b)).unwrap());
    assert_eq!(c.subagent_count(b), 1);
    let destination = DropSpot::Project(PathBuf::from(&lab.dir).join("other"));
    let preview = c.plan_move(a, destination.clone());
    let moved = c.move_thread(a, destination).unwrap();
    assert!(moved);
    assert!(preview.is_ok(), "the server moved the chat but the window refused: {preview:?}");
}

fn sidebar(lab: &Lab) {
    use akerflux::store::ThreadSortBy;
    let (ui, bridge, id) = lab.panel();
    let mut c = bridge.controller.borrow_mut();
    c.rename(id, "Apple");
    let other = c.create_thread(AgentId::OpenCode, &lab.project);
    c.rename(other, "Zebra");
    let separate = c.create_thread(AgentId::OpenCode, PathBuf::from(&lab.dir).join("other"));
    c.rename(separate, "Outside");
    c.select(id);
    let mut settings = c.ui_settings().clone();
    settings.thread_list.sort_by = ThreadSortBy::ChatName;
    settings.thread_list.ascending = true;
    c.set_ui_settings(settings);
    drop(c);
    bridge.refresh(&ui);
    assert_eq!(ui.get_thread_groups().row_count(), 2);
    let group = ui.get_thread_groups().iter().find(|g| g.rows.row_count()==2).unwrap();
    assert_eq!(ui.get_threads().row_data(group.rows.row_data(0).unwrap() as usize).unwrap().title, "Apple");
    ui.set_thread_query("Zebra".into());
    ui.invoke_thread_search_changed();
    until(&ui, &bridge, "search", || ui.get_thread_groups().row_count()==1);
    let header = i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "Sidebar::group-header").next().unwrap();
    header.mock_single_click(slint::platform::PointerEventButton::Left);
    assert!(ui.get_thread_groups().row_data(0).unwrap().collapsed);
    ui.set_thread_query("".into());
    ui.invoke_thread_search_changed();
    let index = |name| ui.get_threads().iter().position(|t| t.title == name).unwrap() as i32;
    ui.set_draft_text("draft for Apple".into());
    ui.invoke_select_thread(index("Zebra"));
    assert!(ui.get_draft_text().is_empty());
    ui.set_draft_text("draft for Zebra".into());
    ui.invoke_select_thread(index("Apple"));
    assert_eq!(ui.get_draft_text(), "draft for Apple");
    ui.invoke_select_thread(index("Zebra"));
    assert_eq!(ui.get_draft_text(), "draft for Zebra");
}

fn clipboard(lab: &Lab) {
    let (ui, bridge, id) = lab.panel();
    use slint::winit_030::WinitWindowAccessor;
    slint::Timer::single_shot(Duration::from_millis(650), || slint::quit_event_loop().unwrap());
    slint::run_event_loop().unwrap();
    assert!(ui.window().has_winit_window());
    let mut cb = arboard::Clipboard::new().unwrap();
    cb.set_image(arboard::ImageData {
        width:2, height:1, bytes:vec![255,0,0,255,0,255,0,255].into(),
    }).unwrap();
    ui.set_draft_text("Screenshot ".into());
    assert_eq!(cb.get_image().unwrap().width, 2);
    let status = ui.invoke_paste_attachment(11, 11);
    assert!(status > 0, "paste status {status}, {}", ui.get_startup_notice());
    assert_eq!(ui.get_draft_attachments().row_count(), 1);
    assert!(ui.invoke_send(ui.get_draft_text()), "{}", ui.get_startup_notice());
    until(&ui, &bridge, "submitted screenshot", || !bridge.controller.borrow().thread(id).unwrap().messages.is_empty());
    let mut reader = lab.client();
    pump(&mut reader, "screenshot over SSH", |c| c.thread(id).is_some_and(|t|
        t.messages.iter().any(|m| !m.screenshots.is_empty() || !m.attachments.is_empty())));
}

fn voice(lab: &Lab) {
    let (ui, bridge, _) = lab.panel();
    use akerflux::voice::{VoiceProvider, VoiceProviderKind};
    let mut settings = VoiceSettings::default();
    settings.providers.push(VoiceProvider {
        id: "voice-1".into(), name: "Test provider".into(),
        kind: VoiceProviderKind::Api {
            base_url: "http://127.0.0.1:9".into(), model: "whisper-1".into(),
            key_file: None, keyring: false,
        },
    });
    settings.default = Some("voice-1".into());
    assert!(bridge.controller.borrow_mut().set_voice_settings(settings));
    bridge.set_voice_test_input(vec![0.2; 48_000], 48_000, 2, "dictated here");
    bridge.refresh(&ui);
    ui.invoke_voice_shortcut();
    assert_eq!(ui.get_voice_state(), "recording");
    bridge.refresh(&ui);
    ui.invoke_voice_shortcut();
    until(&ui, &bridge, "dictation", || ui.get_voice_state()=="idle");
    assert!(ui.get_draft_text().contains("dictated here"));
    ui.invoke_voice_shortcut();
    ui.invoke_voice_cancel();
    assert_eq!(ui.get_voice_state(), "idle");
    ui.invoke_voice_save_key("voice-1".into(), "{file:/tmp/afcheck21/test-key}".into());
    assert_eq!(ui.get_voice_settings_error(), "");
    assert!(ui.get_voice_notice().contains("reference saved"));
    assert!(ui.get_configuration_folder().is_empty());
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let key = home.join("fixture.key");
    fs::write(&key, "fixture-only").unwrap();
    ui.invoke_voice_save_key("voice-1".into(), format!("{{file:{}}}", key.display()).into());
    ui.invoke_voice_shortcut();
    assert_eq!(ui.get_voice_state(), "recording");
    ui.invoke_voice_cancel();
    ui.invoke_voice_language_changed(2);
    ui.invoke_voice_add("own".into(), "Own".into());
    let own = bridge.controller.borrow().voice_settings().providers.last().unwrap().id.clone();
    let path = home.join("local.bin");
    fs::write(&path, "synthetic model marker").unwrap();
    ui.invoke_voice_edit(own.clone().into(), "path".into(), path.to_str().unwrap().into());
    ui.invoke_voice_default(own.into());
    assert!(ui.get_voice_available());
    use akerflux::voice::catalog;
    let installed = catalog::installed_path(&home.join("managed/voice"), &catalog::MODELS[0]);
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    fs::write(&installed, "synthetic model marker").unwrap();
    ui.invoke_voice_add("managed".into(), "Managed".into());
    let id = bridge.controller.borrow().voice_settings().providers.last().unwrap().id.clone();
    ui.invoke_voice_edit(id.clone().into(), "model-index".into(), "0".into());
    ui.invoke_voice_default(id.clone().into());
    assert!(ui.get_voice_available());
    ui.invoke_voice_delete_model(id.into());
    assert!(!installed.exists(), "{}", ui.get_voice_settings_error());
    assert!(lab.client().voice_settings().providers.is_empty());
}

fn content(lab: &Lab) {
    use akerflux::ui::TranscriptSelection;
    use i_slint_core::platform::Clipboard;
    let (ui, bridge, _) = lab.panel();
    assert!(ui.invoke_send("**bold**\n\n> quoted\n\n## Heading\n\n[Browser test](https://example.invalid/af21)".into()));
    until(&ui, &bridge, "rendered Markdown", || ui.get_items().iter().any(|row| row.blocks.row_count() >= 3));
    let row = ui.get_items().iter().find(|r| r.blocks.row_count() >= 3).unwrap();
    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle(row.id.clone());
    assert_eq!(selection.get_checked_count(), 1);
    selection.invoke_copy_selected();
    let clip = i_slint_core::window::WindowInner::from_pub(ui.window()).context().platform();
    assert!(clip.clipboard_text(Clipboard::DefaultClipboard).unwrap().contains("Heading"));
    selection.invoke_begin();
    selection.invoke_toggle(row.id);
    selection.invoke_quote();
    assert!(ui.get_draft_text().contains("quoted"));
}

fn an_individual_update_stays_on_the_connector_card_over_ssh() {
    use crate::managed_connections::{publish_claude_update, two_claude_connectors};
    use akerflux::api::ApiServer;
    use akerflux::ui::AdapterUpdatesModel;
    use std::sync::mpsc;

    let dir = scratch();
    let ssh_config = std::env::var("AF21_SSH_CONFIG").unwrap();
    assert!(ssh_config.starts_with("/tmp/as21."));
    let path = dir.path();
    let profile = path.join("p");
    std::thread::scope(|scope| {
        let (ready, started) = mpsc::channel();
        let (_hold, stop) = mpsc::channel::<()>();
        let isolated = Profile::new(&profile);
        scope.spawn(move || {
            let (mut controller, _, archive) = two_claude_connectors(path);
            publish_claude_update(&mut controller, "9.0.0", &archive);
            assert!(!controller.adapter_update_view().open);
            let mut server = ApiServer::start(&isolated).expect("fixture server");
            ready.send(()).unwrap();
            while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
                controller.poll();
                server.poll(&mut controller);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        started.recv_timeout(TIMEOUT).expect("synthetic package installed");
        i_slint_backend_testing::init_no_event_loop();
        let c = window(Route::Remote(ServerTarget {
            host: "laptop-test".into(),
            program: AKERFLUX.into(),
            profile: profile.display().to_string(),
            ssh: vec!["ssh".into(), "-F".into(), ssh_config],
            wsl: false,
        }));
        let ui = AppWindow::new().unwrap();
        let configs = Rc::new(VecModel::default());
        ui.set_agent_configs(ModelRc::from(configs.clone()));
        let bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(c)), configs);
        ui.show().unwrap();
        bridge.refresh(&ui);
        let updates = ui.global::<AdapterUpdatesModel>();
        until(&ui, &bridge, "update offered on the card", || {
            ui.get_agent_configs().iter().any(|row| row.id == "claude-code" && row.update_version == "9.0.0")
        });
        assert!(!updates.get_open());
        updates.invoke_update("claude-code".into());
        until(&ui, &bridge, "installed from the card", || {
            assert!(!updates.get_open());
            bridge.controller.borrow().managed_settings().get("claude-code")
                .is_some_and(|pkg| pkg.version == "9.0.0")
        });
    });
}

fn reopen(lab: &Lab) {
    let (ui, bridge, id) = lab.panel();
    until(&ui, &bridge, "two items", || ui.get_items().row_count() == 2);
    for _ in 0..100 {
        bridge.pump(&ui);
        std::thread::sleep(Duration::from_millis(25));
    }
    let loading = ui.get_transcript_loading();
    assert_eq!(bridge.controller.borrow().thread(id).unwrap().messages.len(), 2);
    ui.invoke_transcript_toggle_expanded(0, "thinking".into(), false);
    assert!(ui.get_items().row_data(0).unwrap().thinking_expanded);
    ui.invoke_transcript_toggle_expanded(0, "thinking".into(), true);
    assert!(!ui.get_items().row_data(0).unwrap().thinking_expanded);
    assert!(!loading, "two messages displayed, loading indicator still present");
}

fn upload(lab: &Lab) {
    use akerflux::server_files::{MAX_UPLOAD, upload};
    let client = lab.client();
    let calls = client.ssh_calls().unwrap();
    let size = 49 * 1024 * 1024;
    assert!(size < MAX_UPLOAD);
    let path = upload(&calls, "test.bin", vec![0x55; size]).unwrap();
    assert!(path.starts_with(&lab.dir));
    assert_eq!(lab.run(&format!("wc -c < '{}'", path.display()), &[]), size.to_string());
}

fn background(lab: &Lab, active: bool) {
    use slint::platform::WindowEvent;
    let (ui, bridge, id) = lab.panel();
    let mut other = lab.client();
    pump(&mut other, "second window ready", |c| c.thread(id).is_some());
    let run = |duration| {
        slint::Timer::single_shot(duration, || slint::quit_event_loop().unwrap());
        slint::run_event_loop().unwrap();
    };
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(active));
    run(Duration::from_secs(2));
    assert!(other.rename(id, "Changed in another window"));
    assert!(other.send(id, "sent in another window"));
    run(Duration::from_secs(3));
    ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    run(Duration::from_secs(2));
    let state = bridge.controller.borrow();
    let thread = state.thread(id).unwrap();
    let shown = ui.get_threads().row_data(0).unwrap();
    eprintln!("controller {:?}, {} messages; visible {:?}, {} items", thread.title,
        thread.messages.len(), shown.title, ui.get_items().row_count());
    assert_eq!(thread.title, "Changed in another window");
    assert!(!thread.messages.is_empty());
    assert_eq!(shown.title.as_str(), thread.title);
    assert!(ui.get_items().row_count() > 0);
}

fn scoped(lab: &Lab) {
    let (ui, bridge, _) = lab.panel();
    let m = ui.global::<ProjectSettingsModel>();
    ui.invoke_new_thread();
    let index = ui.get_agents().iter().position(|name| name == "OpenCode").unwrap();
    ui.set_new_thread_agent_index(index as i32);
    ui.set_new_thread_workspace(lab.project.to_str().unwrap().into());
    ui.set_configure_new_thread(true);
    ui.invoke_new_thread_submit();
    assert!(m.get_draft_chat(), "{}", ui.get_new_thread_error());
    let id = bridge.controller.borrow().selection().unwrap();
    let entries = [
        (1, "sample", r#"{"command":"cat"}"#),
        (2, "sample-skill", "Print the current time."),
    ];
    for scope in ["new-agent", lab.project.to_str().unwrap()] {
        m.invoke_open_scope(scope.into());
        for (tab, name, content) in entries {
            m.invoke_select_tab(tab);
            m.invoke_edit("".into());
            m.set_name(name.into());
            m.set_description("Test entry".into());
            m.set_content(content.into());
            m.set_enabled(false);
            m.invoke_save();
            assert_eq!(m.get_error(), "");
            m.invoke_open_scope(scope.into());
            m.invoke_select_tab(tab);
            let row = m.get_items().iter().find(|row| row.name == name).expect("saved entry");
            m.invoke_toggle(row.id.clone(), true);
            assert_eq!(m.get_error(), "");
            m.invoke_toggle(row.id.clone(), false);
            m.invoke_remove(row.id);
            assert_eq!(m.get_error(), "");
            assert!(!m.get_items().iter().any(|row| row.name == name));
        }
    }
    m.invoke_open_scope("new-agent".into());
    m.invoke_start_agent();
    assert!(!m.get_open(), "{}", m.get_error());
    let mut other = lab.client();
    pump(&mut other, "the configured chat on another connection", |c| {
        c.thread(id).is_some() && !c.session_config(id).options.is_empty()
    });
}
