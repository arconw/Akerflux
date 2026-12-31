//! The short `af` commands and the shared aliases, called the way an agent
//! calls them: through the PATH and the credential its adapter was given.

use crate::support::{TempDirWithReadOnlyChildren, isolated_command, owner_call, require_approvals, scratch};
use akerflux::api::{ApiServer, Profile};
use akerflux::aliases::{Alias, AliasValue, Audience};
use akerflux::app::{Controller, DropSpot};
use akerflux::domain::ThreadId;
use akerflux::store::{AgentSetting, PersistedState, UiSettings};
use akerflux::ui::{AppBridge, AppWindow, ProjectSettingsModel};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_akerflux");
const FIXTURE: &str = env!("CARGO_BIN_EXE_acp-fixture");
const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Ran {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

impl Ran {
    #[track_caller]
    pub fn ok(self) -> String {
        assert_eq!(self.code, Some(0), "stdout: {}\nstderr: {}", self.out, self.err);
        self.out
    }
}

/// A process that ends with its test, also when the test fails.
pub(crate) struct Started(pub(crate) Option<Child>);

impl Started {
    pub(crate) fn get(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A host in the test process, so a test can also drag chats.
pub struct Setup {
    pub project: PathBuf,
    pub profile: PathBuf,
    /// `None` only while the host starts again.
    server: Option<ApiServer>,
    pub controller: Controller,
    pub root: TempDirWithReadOnlyChildren,
}

impl Setup {
    /// "Allow all" is on, as in a new profile.
    pub fn new() -> Self {
        Self::with_approvals(false)
    }

    pub fn with_approvals(required: bool) -> Self {
        let root = TempDirWithReadOnlyChildren(scratch());
        let path = root.path().canonicalize().unwrap();
        let (project, profile) = (path.join("project"), path.join("p"));
        fs::create_dir_all(project.join("docs")).unwrap();
        fs::write(project.join("docs/spec.md"), "the spec").unwrap();
        fs::create_dir(path.join("env")).unwrap();
        if required {
            require_approvals(&profile);
        }

        let adapter = path.join("adapter.sh");
        let script = format!(
            r#"#!/bin/sh
export AKERFLUX_CLI='{BIN}'
chat='{0}/env/'"${{AKERFLUX_CHAT##*-}}"
cat /proc/self/mountinfo > "$chat.mounts"
printf '%s\n' "PATH=$PATH" "AKERFLUX_CHAT=$AKERFLUX_CHAT" "AKERFLUX_CLI=$AKERFLUX_CLI" \
    "AKERFLUX_CALLER=$AKERFLUX_CALLER" "AKERFLUX_ENDPOINT=$AKERFLUX_ENDPOINT" \
    "AKERFLUX_PROFILE=$AKERFLUX_PROFILE" "AKERFLUX_GRANT=$AKERFLUX_GRANT" > "$chat.$$.tmp"
mv "$chat.$$.tmp" "$chat"
tee "$chat.in" | '{FIXTURE}' "$@"
"#,
            path.display()
        );
        fs::write(&adapter, script).unwrap();
        fs::set_permissions(&adapter, fs::Permissions::from_mode(0o755)).unwrap();
        let mut state = PersistedState::empty(UiSettings::default());
        for id in ["opencode", "codex"] {
            state.agents.agents.push(AgentSetting {
                id: id.into(),
                enabled: true,
                command: adapter.display().to_string(),
                args: "--mode subagent-child".into(),
                ..Default::default()
            });
        }
        let profile_handle = Profile::new(&profile);
        profile_handle.store().save(&state).unwrap();
        let (server, controller) = Self::start_host(&profile);
        Self {
            root,
            project,
            profile,
            server: Some(server),
            controller,
        }
    }

    pub(crate) fn approve_model_edit(&mut self, chat: u64, for_chat: bool) {
        let pending = self.owner("permissions.pending", json!({}));
        let request = pending["requests"].as_array().unwrap().iter().find(|request| {
            request["owning_thread"] == chat
                && request["target"].as_str().is_some_and(|target| target.contains("models:"))
        }).expect("pending model change");
        let scope = if for_chat { "chat_model_edits" } else { request["scope"].as_str().unwrap() };
        self.owner("permissions.approve", json!({"request_id":request["id"], "scope":scope}));
    }

    fn start_host(profile: &Path) -> (ApiServer, Controller) {
        let profile = Profile::new(profile);
        let server = ApiServer::start(&profile).unwrap();
        let mut controller = Controller::production(Some(profile.store()));
        server.apply_launch_environment(&mut controller);
        // The host runs inside the test binary, which is not the CLI.
        controller.open_aliases(&profile, Path::new(BIN));
        (server, controller)
    }

    /// Closes the app and starts it again.
    pub fn restart(&mut self) {
        self.controller.save().unwrap();
        self.controller.shutdown();
        self.server = None;
        let (server, controller) = Self::start_host(&self.profile);
        self.server = Some(server);
        self.controller = controller;
    }

    fn pump(&mut self) {
        let changed = self.controller.poll();
        let server = self.server.as_mut().unwrap();
        if server.poll(&mut self.controller) || changed {
            server.publish(&mut self.controller);
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    #[track_caller]
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.pump();
        }
    }

    /// A top-level chat whose adapter has started.
    pub fn chat(&mut self, project: &Path) -> u64 {
        let id = self.controller.create_thread(akerflux::agents::AgentId::OpenCode, project.to_path_buf());
        self.controller.connect(id).unwrap();
        self.until("the adapter to start", |setup| setup.env_file(id.get()).exists());
        id.get()
    }

    fn env_file(&self, chat: u64) -> PathBuf {
        self.root.path().join("env").join(chat.to_string())
    }

    /// Whether the adapter of a chat sees `folder` as a read-only mount.
    pub fn sees_read_only(&mut self, chat: u64, folder: &Path) -> bool {
        self.until("the adapter to record its mounts", |setup| setup.env_file(chat).exists());
        let mounts = self.root.path().join(format!("env/{chat}.mounts"));
        fs::read_to_string(mounts).unwrap().lines().any(|line| {
            let fields = line.split(' ').collect::<Vec<_>>();
            Path::new(fields[4]) == folder && fields[5].split(',').any(|option| option == "ro")
        })
    }

    /// The texts of all prompts that the adapter of a chat has got.
    pub fn prompts(&self, chat: u64) -> Vec<String> {
        let sent = fs::read_to_string(self.root.path().join(format!("env/{chat}.in")));
        let sent = sent.unwrap_or_default();
        let messages = sent.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
        messages
            .filter(|message| message["method"] == "session/prompt")
            .map(|message| {
                let blocks = message["params"]["prompt"].as_array().unwrap().iter();
                blocks.filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n\n")
            })
            .collect()
    }

    /// Runs a program with the environment of one chat's adapter.
    pub(crate) fn run(&mut self, chat: u64, program: &str, args: &[&str], input: &str) -> Ran {
        let child = self.start(chat, program, args, input);
        self.finish(child)
    }

    pub(crate) fn start(&mut self, chat: u64, program: &str, args: &[&str], input: &str) -> Started {
        self.until("the adapter to start", |setup| setup.env_file(chat).exists());
        let env = fs::read_to_string(self.env_file(chat)).unwrap();
        let env = env.lines().filter_map(|line| line.split_once('=')).collect::<HashMap<_, _>>();
        let mut command = isolated_command("/bin/sh");
        command
            .args(["-c", "exec \"$@\"", "sh", program])
            .args(args)
            .current_dir(&self.project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.envs(env);
        let mut child = command.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes()).unwrap();
        Started(Some(child))
    }

    #[track_caller]
    pub(crate) fn finish(&mut self, mut started: Started) -> Ran {
        let deadline = Instant::now() + TIMEOUT;
        while started.get().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the command did not finish");
            self.pump();
        }
        let output = started.0.take().unwrap().wait_with_output().unwrap();
        Ran {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    pub fn af(&mut self, chat: u64, args: &[&str]) -> Ran {
        self.run(chat, "af", args, "")
    }

    pub fn owner(&mut self, method: &'static str, params: Value) -> Value {
        let profile = self.profile.clone();
        let call = std::thread::spawn(move || owner_call(&profile, method, params));
        while !call.is_finished() {
            self.pump();
        }
        let (code, value) = call.join().unwrap();
        assert_eq!(code, Some(0), "{method}: {value}");
        value
    }

    /// `af new` without a brief. Returns the ID.
    pub fn child(&mut self, parent: u64, title: &str) -> u64 {
        let line = self.af(parent, &["new", "codex", title]).ok();
        line.split('\t').next().unwrap().parse().unwrap()
    }

    fn alias_names(&mut self, chat: u64) -> Vec<String> {
        let listed = self.af(chat, &["--json", "alias"]).ok();
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let names = listed["aliases"].as_array().unwrap().iter();
        names.map(|alias| alias["name"].as_str().unwrap().to_owned()).collect()
    }

    /// The short path of a path alias, as `af alias NAME` prints it.
    fn link(&mut self, chat: u64, name: &str) -> PathBuf {
        let line = self.af(chat, &["alias", name]).ok();
        line.split('\t').nth(1).unwrap().split(" -> ").next().unwrap().into()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.controller.shutdown();
    }
}

#[test]
fn one_command_starts_a_checked_subagent_with_its_brief() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);

    let args = ["new", "code", "Review", "--model", "claude-sonnet", "--effort", "max", "-"];
    let out = setup.run(parent, "af", &args, "Review this change").ok();
    let (line, reminder) = out.split_once('\n').unwrap();
    let fields = line.split('\t').collect::<Vec<_>>();
    assert_eq!(fields[1..], ["started", "codex", "claude-sonnet", "max", "Review"], "{out}");
    assert_eq!(
        reminder.trim(),
        "Your Akerflux tools: threads, subagents, issues, aliases, jobs, skills, mcp, scripts, queue, workspace. See `af help`."
    );
    let first = fields[0];

    setup.af(parent, &["wait", first]).ok();
    let read = setup.af(parent, &["read", first]).ok();
    assert!(read.contains("idle") && read.contains("launch-auth:caller=agent"), "{read}");
    let list = setup.af(parent, &["read", first, "--list"]).ok();
    assert!(list.contains("Review this change"), "{list}");

    let own = setup.af(parent, &["send", first, "Once more"]).ok();
    assert!(!own.contains("Akerflux tools"), "a message to an own child: {own}");
    setup.af(parent, &["wait", first]).ok();

    let second = setup.child(parent, "Second").to_string();
    let listed = setup.af(parent, &["ls"]).ok();
    assert_eq!(listed.lines().count(), 2, "{listed}");
    let removed = setup.af(parent, &["rm", first, "999999", &second]);
    assert_ne!(removed.code, Some(0));
    assert!(removed.out.contains(&format!("{first}\tdeleted")), "{}", removed.out);
    assert!(removed.out.contains(&format!("{second}\tdeleted")), "{}", removed.out);
    assert_eq!(setup.af(parent, &["ls"]).ok(), "");
}

#[test]
fn a_rejected_model_names_the_choices_and_leaves_nothing_behind() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);
    let failed = setup.af(parent, &["new", "codex", "Review", "--model", "nope", "Brief"]);
    assert_eq!(failed.code, Some(5));
    assert!(failed.err.contains("claude-haiku"), "{}", failed.err);
    assert_eq!(setup.af(parent, &["ls"]).ok(), "");

    let missing = setup.af(parent, &["new", "codex", "Review", "-f", "no-such-file"]);
    assert_eq!(missing.code, Some(2));
    let unknown = setup.af(parent, &["new", "gemini", "Review"]);
    assert_eq!(unknown.code, Some(2));
    assert!(unknown.err.contains("codex"), "{}", unknown.err);

    assert_eq!(setup.af(parent, &["ls"]).ok(), "");
}

#[test]
fn a_parent_sees_the_limits_that_the_connectors_of_its_children_report() {
    let mut setup = Setup::new();
    let (project, root) = (setup.project.clone(), setup.root.path().canonicalize().unwrap());
    let adapter = root.join("adapter.sh").display().to_string();
    let marker = |id: &str| root.join(format!("{id}.calls"));
    for (id, args) in [
        ("claude-code", "--quota session"),
        ("codex", "--quota now"),
        ("antigravity", "acp"),
    ] {
        let calls = marker(id).display().to_string();
        // Everything before `acp` belongs to the program, not to the adapter.
        setup.controller.upsert_agent_setting(AgentSetting {
            id: id.into(),
            enabled: true,
            command: adapter.clone(),
            args: format!("--marker-file '{calls}' {args} --mode subagent-child"),
            ..Default::default()
        });
    }
    let parent = setup.chat(&project);
    assert_eq!(setup.af(parent, &["limits"]).ok(), "No subagents.\n");

    let mut add = |connector: &str| {
        let line = setup.af(parent, &["new", connector, "Child"]).ok();
        line.split('\t').next().unwrap().to_owned()
    };
    let children = ["claude-code", "codex", "codex", "antigravity", "opencode"].map(&mut add);
    let calls = |id: &str| fs::read_to_string(marker(id)).unwrap_or_default();
    let count = |id: &str, call: &str| calls(id).lines().filter(|line| *line == call).count();
    let before = count("claude-code", "session/new");
    assert_eq!(count("codex", "quota/status"), 0, "nothing is asked before the parent asks");

    let [claude, codex, second, google, opencode] = &children;
    let plan = "  Plan usage\tWeekly limit\t100% used\texceeded\n  Extra usage\tunavailable\n";
    let expected = format!(
        "claude-code\tClaude Code\t#{claude}\n{plan}\
         codex\tCodex\t#{codex} #{second}\n{plan}\
         antigravity\tAntigravity\t#{google}\n  Gemini Models\tWeekly Limit\t40.5% used\n\
         opencode\tOpenCode\t#{opencode}\n  does not report usage limits\n"
    );
    assert_eq!(setup.af(parent, &["limits"]).ok(), expected);
    let listed = setup.af(parent, &["--json", "subagents", "limits"]).ok();
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["connectors"][1]["status"], "reported");
    assert_eq!(listed["connectors"][1]["pools"][0]["limits"][0]["window"], "P7D");
    assert!(!listed.to_string().contains("Fixture plan"), "{listed}");

    // The second call repeated the answers of the first one.
    assert_eq!(count("claude-code", "quota/status"), 2);
    assert_eq!(count("claude-code", "session/new"), before + 1);
    assert_eq!(count("codex", "quota/status"), 1);
    assert_eq!(count("antigravity", "usage"), 1);

    // An API key has no limits to show, and a broken connector hides nothing.
    for (id, command, env) in [("antigravity", &adapter, "GEMINI_API_KEY=fixture-key"), ("codex", &"/missing".into(), "")] {
        let agent = akerflux::agents::AgentId::parse(id).unwrap();
        let setting = setup.controller.agent_setting(agent).unwrap();
        setup.controller.upsert_agent_setting(AgentSetting { command: command.clone(), env: env.into(), ..setting });
    }
    let changed = setup.af(parent, &["limits"]).ok();
    assert!(changed.contains("\n  does not report usage limits with an API key\n"), "{changed}");
    assert!(changed.contains("\n  failed: ACP command not found: /missing\n"), "{changed}");
    assert!(changed.contains(plan), "{changed}");

    // Another chat sees only the connectors of its own children.
    let other = setup.chat(&project);
    assert_eq!(setup.af(other, &["limits"]).ok(), "No subagents.\n");
}

#[test]
fn a_usage_subscription_checks_quota_without_prompting_and_survives_restart() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let marker = setup.root.path().join("quota.calls");
    setup.controller.upsert_agent_setting(AgentSetting {
        id: "codex".into(),
        enabled: true,
        command: setup.root.path().join("adapter.sh").display().to_string(),
        args: format!("--quota now --marker-file '{}' --mode subagent-child", marker.display()),
        ..Default::default()
    });
    let id = setup.chat(&project);
    let chat = ThreadId::new(id);
    let output = setup.af(id, &["limits", "subscribe", "opencode", "80"]).ok();
    assert_eq!(output, "OpenCode does not report usage limits.\n");
    assert_ne!(setup.af(id, &["limits", "subscribe", "codex", "101"]).code, Some(0));
    setup.controller.stop(chat);
    assert_eq!(setup.af(id, &["limits", "subscribe", "codex", "80"]).ok(), "Subscribed to Codex usage at 80% used\n");
    let notified = |setup: &Setup| setup.controller.thread(chat).unwrap().messages.iter()
        .filter(|message| message.host && message.text.starts_with("[Akerflux] Connector usage changed:\n"))
        .map(|message| message.text.clone()).collect::<Vec<_>>();
    assert!(notified(&setup).is_empty());
    setup.restart();
    assert!(setup.controller.send(chat, "Resume"));
    setup.until("the saved usage update", |setup| notified(setup).len() == 1);
    assert!(notified(&setup)[0].contains("Codex, Weekly limit reached 100.0% used (threshold 80%)."));
    let calls = fs::read_to_string(marker).unwrap();
    assert!(calls.lines().any(|line| line == "quota/status"), "{calls}");
    assert!(!calls.lines().any(|line| line.starts_with("prompt:") || line == "session/new"), "{calls}");
    setup.until("the subscriber to finish", |setup| setup.controller.thread_state(chat) == "idle");
    assert_eq!(setup.af(id, &["limits", "unsubscribe", "codex"]).ok(), "Unsubscribed from Codex usage\n");
}

#[test]
fn a_main_subscription_batches_attributed_pushes_and_omits_its_own() {
    use akerflux::desktop_sync::Call;
    use akerflux::git_panel::{Action, RemoteOp};
    use crate::worktrees::{git, repository};

    let mut setup = Setup::new();
    let project = setup.project.clone();
    repository(&project);
    let remote = setup.root.path().join("remote.git");
    git(&project, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&project, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&project, &["push", "-u", "origin", "main"]);
    let subscriber = setup.chat(&project);
    let writer = setup.chat(&project);
    let chat = ThreadId::new(subscriber);
    let notices = |setup: &Setup| setup.controller.thread(chat).unwrap().messages.iter()
        .filter(|message| message.host && message.text.starts_with("[Akerflux] Project main changed:\n"))
        .map(|message| message.text.clone()).collect::<Vec<_>>();
    assert_eq!(setup.af(subscriber, &["main", "subscribe"]).ok(), "Subscribed to changes to origin/main\n");
    setup.controller.stop(chat);
    git(&project, &["commit", "--allow-empty", "-m", "Own push"]);
    setup.af(subscriber, &["main", "push"]).ok();
    git(&project, &["commit", "--allow-empty", "-m", "Peer first"]);
    git(&project, &["commit", "--allow-empty", "-m", "Peer second"]);
    setup.af(writer, &["main", "push"]).ok();
    setup.af(writer, &["main", "push"]).ok();
    git(&project, &["commit", "--allow-empty", "-m", "Unattributed push"]);
    git(&project, &["push", "origin", "main"]);
    git(&project, &["commit", "--allow-empty", "-m", "Window push"]);
    let push = Call::Git { workspace: project.clone(), op: RemoteOp::Execute { action: Action::Push } };
    assert_eq!(setup.owner("desktop.call", json!({ "call": push })), "Push completed.");
    assert!(notices(&setup).is_empty());

    setup.restart();
    assert!(setup.controller.send(chat, "Resume"));
    setup.until("the saved main pushes", |setup| notices(setup).len() == 1);
    let delivered = notices(&setup).pop().unwrap();
    assert_eq!(delivered.matches("pushed to origin/main").count(), 2, "{delivered}");
    for expected in [format!("Chat #{writer} pushed"), "Peer first".into(), "Peer second".into(),
        "The user pushed".into(), "Window push".into(), "Pusher unknown.".into(), "Unattributed push".into()] {
        assert!(delivered.contains(&expected), "{delivered}");
    }
    assert!(!delivered.contains("Own push"), "{delivered}");
    setup.until("the subscriber to finish", |setup| setup.controller.thread_state(chat) == "idle");
    assert_eq!(setup.af(subscriber, &["main", "unsubscribe"]).ok(), "Unsubscribed from changes to origin/main\n");
    git(&project, &["commit", "--allow-empty", "-m", "After unsubscribe"]);
    let push = Call::Git { workspace: project, op: RemoteOp::Execute { action: Action::Push } };
    setup.owner("desktop.call", json!({ "call": push }));
    assert_eq!(notices(&setup), [delivered]);
}

#[test]
fn a_main_subscription_recovers_fetch_and_intermediate_ref_moves_after_restart() {
    use crate::worktrees::{git, repository};

    let mut setup = Setup::new();
    let project = setup.project.clone();
    repository(&project);
    let remote = setup.root.path().join("remote.git");
    let external = setup.root.path().join("external");
    git(&project, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&project, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&project, &["push", "-u", "origin", "main"]);
    let before = git(&project, &["rev-parse", "origin/main"]);
    git(&project, &["clone", "--quiet", "--branch", "main", remote.to_str().unwrap(), external.to_str().unwrap()]);
    let id = setup.chat(&project);
    let chat = ThreadId::new(id);
    setup.af(id, &["main", "subscribe"]).ok();
    setup.controller.stop(chat);
    git(&external, &["commit", "--allow-empty", "-m", "From another checkout"]);
    git(&external, &["push", "origin", "main"]);
    assert_eq!(git(&project, &["rev-parse", "origin/main"]), before);

    git(&project, &["fetch", "origin"]);
    let after = git(&project, &["rev-parse", "origin/main"]);
    git(&project, &["update-ref", "refs/remotes/origin/main", &before]);
    git(&project, &["update-ref", "refs/remotes/origin/main", &after]);
    setup.restart();
    assert!(setup.controller.send(chat, "Resume"));
    let notices = |setup: &Setup| setup.controller.thread(chat).unwrap().messages.iter()
        .filter(|message| message.host && message.text.starts_with("[Akerflux] Project main changed:\n"))
        .map(|message| message.text.clone()).collect::<Vec<_>>();
    setup.until("the fetched and intermediate moves", |setup| notices(setup).len() == 1);
    let delivered = notices(&setup).pop().unwrap();
    assert_eq!(delivered.matches("Pusher unknown.").count(), 3, "{delivered}");
    assert_eq!(delivered.matches("From another checkout").count(), 3, "{delivered}");
    assert!(delivered.contains("Removed "), "{delivered}");
}

#[test]
fn a_message_to_a_chat_of_somebody_else_brings_the_reminder() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (parent, other) = (setup.chat(&project), setup.chat(&project));
    let child = setup.child(other, "Theirs").to_string();
    let sent = setup.af(parent, &["send", &child, "Hello"]).ok();
    assert!(sent.contains("Your Akerflux tools: threads,"), "{sent}");
    let urgent = setup.af(parent, &["send", &child, "Hello", "--urgent"]);
    assert_eq!(urgent.code, Some(2));
    setup.af(parent, &["send", &child, "Later", "--after-turn", "--replace"]).ok();
    let mine = setup.child(parent, "Mine").to_string();
    setup.af(parent, &["send", &mine, "Later", "--after-turn"]).ok();
    let both = setup.af(parent, &["send", &mine, "Now", "--after-turn", "--urgent"]);
    assert_ne!(both.code, Some(0));
}

#[test]
fn aliases_reach_the_chosen_chats_and_follow_a_dragged_one() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (parent, other) = (setup.chat(&project), setup.chat(&project));
    let (child, sibling) = (setup.child(parent, "One"), setup.child(parent, "Two"));

    setup.af(parent, &["alias", "path", "spec.md", "docs/spec.md"]).ok();
    setup.af(parent, &["alias", "path", "kids", "docs", "--for", "children"]).ok();
    let group = child.to_string();
    setup.af(parent, &["alias", "cmd", "test", "cargo test", "--for", &group]).ok();
    assert_eq!(setup.alias_names(parent), ["kids", "spec.md", "test"]);
    assert_eq!(setup.alias_names(child), ["kids", "spec.md", "test"]);
    assert_eq!(setup.alias_names(sibling), ["kids", "spec.md"]);
    assert_eq!(setup.alias_names(other), ["spec.md"], "the default is the project");

    // A file tool gets the plain path. There is nothing to expand in it.
    let link = setup.link(child, "kids");
    assert_eq!(link, setup.profile.join(format!("p/project/{child}/kids")));
    assert_eq!(fs::read_to_string(link.join("spec.md")).unwrap(), "the spec");
    assert_eq!(fs::read_dir(&project).unwrap().count(), 1, "nothing is added to the project");
    fs::write(setup.link(other, "spec.md"), "edited").unwrap();
    assert_eq!(fs::read_to_string(project.join("docs/spec.md")).unwrap(), "edited");

    setup.af(other, &["alias", "path", "theirs", "docs", "--for", "children"]).ok();
    let spot = DropSpot::Under(ThreadId::new(other));
    assert!(setup.controller.move_thread(ThreadId::new(child), spot).unwrap());
    setup.pump();
    assert!(!link.exists(), "the link of the former parent is gone");
    assert_eq!(setup.alias_names(child), ["spec.md", "test", "theirs"]);
    let waited = setup.af(parent, &["wait", &child.to_string()]).ok();
    assert!(waited.contains("\tidle\tOne"), "it still exists: {waited}");

    let elsewhere = setup.root.path().canonicalize().unwrap().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let spot = DropSpot::Project(elsewhere);
    assert!(setup.controller.move_thread(ThreadId::new(sibling), spot).unwrap());
    setup.pump();
    let place = setup.controller.chat_place_of(ThreadId::new(sibling)).unwrap();
    assert!(setup.controller.aliases().visible(&place).is_empty());
    let waited = setup.af(parent, &["wait", &sibling.to_string()]).ok();
    assert!(waited.contains("\tidle\tTwo"), "{waited}");

    let root = setup.root.path().to_owned();
    drop(setup);
    assert!(!root.exists(), "the alias folders must be removable");
}

#[test]
fn only_the_owner_of_an_alias_changes_it() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (parent, other) = (setup.chat(&project), setup.chat(&project));
    setup.af(parent, &["alias", "cmd", "test", "cargo test"]).ok();
    let taken = setup.af(other, &["alias", "cmd", "test", "rm -rf ."]);
    assert!(taken.err.contains("already used"), "{}", taken.err);
    let foreign = setup.af(other, &["alias", "rm", "test"]);
    assert_eq!(foreign.code, Some(5), "{}", foreign.err);
    setup.af(parent, &["alias", "cmd", "test", "cargo test --lib"]).ok();
    assert!(setup.af(other, &["alias", "test"]).ok().contains("cargo test --lib"));

    // The owner is gone, so the name is free to clean up.
    assert!(setup.controller.delete(ThreadId::new(parent)));
    setup.af(other, &["alias", "rm", "test"]).ok();
    assert!(setup.alias_names(other).is_empty());
}

#[test]
fn a_command_alias_is_text_and_never_a_way_to_run_it() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    setup.af(chat, &["alias", "cmd", "mark", "touch marked"]).ok();
    assert_eq!(setup.af(chat, &["mark"]).code, Some(2));
    assert_eq!(setup.af(chat, &["run", "mark"]).code, Some(127), "a name is not its command");
    let expanded = setup.run(chat, "sh", &["-c", "$(af alias mark | cut -f2)"], "");
    assert_ne!(expanded.code, Some(0));
    assert!(!project.join("marked").exists());
    let hidden = setup.af(chat, &["alias", "cmd", "x", "ls\nrm -rf ."]);
    assert_eq!(hidden.code, Some(2));
    // It cannot stand in for a connector either.
    assert_eq!(setup.af(chat, &["new", "mark", "Title"]).code, Some(2));
}

#[test]
fn every_agent_learns_to_queue_heavy_commands_and_to_save_what_it_repeats() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    setup.owner("threads.send", json!({ "thread": lead, "text": "Fix a typo" }));
    let child = setup.child(lead, "Parser");
    setup.af(lead, &["send", &child.to_string(), "Fix the parser"]).ok();
    for chat in [lead, child] {
        setup.until("the prompt", |setup| !setup.prompts(chat).is_empty());
        let prompt = setup.prompts(chat).remove(0);
        assert!(prompt.contains("heavy command with `af run COMMAND`"), "{prompt}");
        assert!(prompt.contains("save it as an alias before you go on"), "{prompt}");
        assert!(prompt.contains("read a part before the first command it covers"), "{prompt}");
        assert!(prompt.contains("runs in Akerflux only with `af send`"), "{prompt}");
        assert!(prompt.contains("no shared aliases yet: add the first one"), "{prompt}");
    }

    let general = setup.af(lead, &["skill", "show"]).ok();
    for part in [
        "`af run COMMAND [ARGUMENT...]`",
        "judge it before you run it",
        "wrap it in `eval`",
        "## Aliases first, and save what you repeat",
        "Parent or subagent, read them before you look for anything",
        "Each comes once, so do what it says before you go on.",
        "Commit what you complete without asking, as a parent and as a subagent, and follow the commit rule of the project.",
        "Akerflux asks them itself and answers that an approval is pending",
        "keep them as issues without asking",
        "for which you only choose the name (`af alias save NAME`)",
        "Replace it, with the command that is printed, only if the suggestion is what that name should hold",
        "Write to a chat or session that runs in Akerflux only with `af send`",
    ] {
        assert!(general.contains(part), "{part} is missing in {general}");
    }
    let rules = general.find("## Rules for every chat").unwrap();
    assert!(general.find("## Aliases first").unwrap() < rules, "aliases come first");
    let guide = setup.af(lead, &["skill", "show", "subagents"]).ok();
    assert!(guide.contains("`af skill show`"), "it names the general skill: {guide}");
}

#[test]
fn a_new_session_gets_the_aliases_of_its_project_in_its_first_message() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    setup.af(lead, &["alias", "path", "spec", "docs/spec.md"]).ok();
    setup.af(lead, &["alias", "cmd", "test", "cargo test --test it"]).ok();
    setup.af(lead, &["alias", "cmd", "mine", "make lint", "--for", &lead.to_string()]).ok();
    let long = format!("echo {}", "x".repeat(400));
    setup.af(lead, &["alias", "cmd", "long", &long]).ok();
    let child = setup.child(lead, "Parser");
    setup.af(lead, &["send", &child.to_string(), "Fix the parser"]).ok();
    setup.until("the prompt", |setup| !setup.prompts(child).is_empty());
    let prompt = setup.prompts(child).remove(0);
    let link = setup.link(child, "spec");
    for part in [
        "These are the shared aliases of this project.".to_owned(),
        format!("- spec (path): {} -> {}", link.display(), project.join("docs/spec.md").display()),
        "- test (command): cargo test --test it".to_owned(),
        "judge it, then type it out yourself".to_owned(),
        format!("- long (command): echo {}…\n", "x".repeat(235)),
    ] {
        assert!(prompt.contains(&part), "{part} is missing in {prompt}");
    }
    assert!(!prompt.contains("make lint"), "an alias for another chat stays out: {prompt}");
}

#[test]
fn a_command_runs_only_after_its_chat_has_got_the_part_of_the_skill_for_it() {
    let mut setup = Setup::new();
    setup.controller.hand_over_skill_parts();
    let project = setup.project.clone();
    let lead = setup.chat(&project);

    // Reading and listing need no part.
    for args in [&["ls"][..], &["issue"], &["alias"], &["role"], &["worktree"], &["models", "codex"]] {
        setup.af(lead, args).ok();
    }
    let refused = setup.af(lead, &["new", "codex", "Parser", "Fix the parser"]);
    assert_eq!(refused.code, Some(5), "{}", refused.out);
    for part in ["Not done yet.", "# Akerflux subagents", "## 1. Decide the setup, never the models", "run the same command again"] {
        assert!(refused.err.contains(part), "{part} is missing in {}", refused.err);
    }
    assert_eq!(setup.af(lead, &["ls"]).ok(), "", "nobody was created");
    let made = setup.af(lead, &["new", "codex", "Parser", "Fix the parser"]).ok();
    let child = made.split('\t').next().unwrap().to_owned();

    // Each part comes once, before the first command it has rules for.
    let refused = setup.af(lead, &["send", &child, "And the printer"]);
    assert_eq!(refused.code, Some(5));
    assert!(refused.err.contains("# Akerflux: updates from subagents"), "{}", refused.err);
    assert!(!setup.af(lead, &["read", &child, "--list"]).ok().contains("And the printer"));
    setup.af(lead, &["send", &child, "And the printer"]).ok();
    setup.af(lead, &["stop", &child]).ok();
    // A new child gets its assignment without that part.
    let other = setup.chat(&project);
    setup.af(other, &["skill", "show", "subagents"]).ok();
    let fresh = setup.child(other, "Fresh").to_string();
    setup.af(other, &["send", &fresh, "Fix the lexer"]).ok();
    setup.af(other, &["rm", &fresh]).ok();
    let refused = setup.af(lead, &["new", "codex", "Printer", "--worktree", "printer"]);
    assert!(refused.err.contains("# Akerflux: worktrees for subagents"), "{}", refused.err);
    let refused = setup.af(lead, &["role", "set", "dev", "--no-models", "Never push."]);
    assert!(refused.err.contains("# Akerflux: roles"), "{}", refused.err);
    setup.af(lead, &["role", "set", "dev", "--no-models", "Never push."]).ok();
    let refused = setup.af(lead, &["issue", "new", "One"]);
    assert!(refused.err.contains("# Akerflux: issues"), "{}", refused.err);
    assert!(setup.af(lead, &["issue"]).ok().contains("were never used"), "no issue was created");
    setup.af(lead, &["issue", "new", "One"]).ok();
    let peer = setup.chat(&project);
    let refused = setup.af(lead, &["send", &peer.to_string(), "Hello"]);
    assert!(refused.err.contains("# Akerflux: other chats"), "{}", refused.err);
    // The part came; whether the message may go is the host's usual decision.
    let again = setup.af(lead, &["send", &peer.to_string(), "Hello"]);
    assert!(!again.err.contains("# Akerflux: other chats"), "{}", again.err);

    // A chat that read a part by itself is not held up.
    for part in ["subagents", "updates"] {
        setup.af(peer, &["skill", "show", part]).ok();
    }
    let made = setup.af(peer, &["new", "codex", "Reviewer"]).ok();
    let reviewer = made.split('\t').next().unwrap().to_owned();
    setup.af(peer, &["send", &reviewer, "Review the parser"]).ok();

    // A subagent gets the part for the commands it has.
    let child = child.parse::<u64>().unwrap();
    setup.af(lead, &["issue", "move", "1", "--chat", &child.to_string()]).ok();
    let refused = setup.af(child, &["issue", "reply", "1", "Done"]);
    assert!(refused.err.contains("The text of an issue belongs to the user"), "{}", refused.err);
    setup.af(child, &["issue", "reply", "1", "Done"]).ok();
    // It cannot create anybody, so it is told that and not the guide.
    let refused = setup.af(child, &["new", "codex", "Deeper"]);
    assert!(!refused.err.contains("# Akerflux subagents"), "{}", refused.err);

    // A new session of the chat has not read anything.
    fs::remove_file(setup.env_file(peer)).unwrap();
    setup.restart();
    setup.controller.hand_over_skill_parts();
    setup.controller.connect(ThreadId::new(peer)).unwrap();
    let refused = setup.af(peer, &["new", "codex", "Second"]);
    assert!(refused.err.contains("# Akerflux subagents"), "{}", refused.err);
}

#[test]
fn a_role_keeps_its_first_model_when_the_guide_is_handed_over_first() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let role = ["role", "set", "dev", "--setup", "codex, claude-haiku, low", "--setup", "opencode, gpt-5"];
    assert_eq!(setup.af(lead, &role).code, Some(4));
    setup.approve_model_edit(lead, false);
    setup.af(lead, &role).ok();
    setup.controller.hand_over_skill_parts();
    let refused = setup.af(lead, &["new", "dev", "Parser", "Fix the parser"]);
    assert_eq!(refused.code, Some(5), "{}", refused.out);
    assert!(refused.err.contains("# Akerflux subagents"), "{}", refused.err);
    assert!(!refused.err.contains("No model of"), "the next model was not tried: {}", refused.err);
    let made = setup.af(lead, &["new", "dev", "Parser", "Fix the parser"]).ok();
    assert!(made.contains("\tcodex\tclaude-haiku\tlow\tParser"), "{made}");
    assert!(made.contains("Took model 1 of the role dev."), "{made}");
}

#[test]
fn every_part_of_the_skill_is_printed_by_its_name() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let general = setup.af(lead, &["skill", "show"]).ok();
    let help = setup.af(lead, &["help"]).ok();
    for (part, has) in [
        ("jobs", "Exit code 75 means that the command has not started"),
        ("issues", "\"To do\" is not an order"),
        ("subagents", "Developers never review their own work"),
        ("updates", "`waiting for a decision`"),
        ("roles", "models cost the user money"),
        ("worktrees", "Do not run `git worktree remove`"),
        ("peers", "`af threads subscribe ID`"),
        ("scripts", "A value arrives as literal text"),
        ("cli", "akerflux --json catalog"),
        ("access", "Never pass `--owner`"),
    ] {
        let text = setup.af(lead, &["skill", "show", part]).ok();
        assert!(text.contains(has), "{has} is missing in {part}: {text}");
        assert!(text.len() < 9000 || part == "subagents", "{part} is one portion: {}", text.len());
        assert!(help.contains(part), "`af help` names {part}");
    }
    assert!(general.len() < 8000, "the page for every chat stays short: {}", general.len());
    let unknown = setup.af(lead, &["skill", "show", "nothing"]);
    assert_ne!(unknown.code, Some(0));
}

#[test]
fn a_role_fills_in_the_setup_of_a_subagent_and_there_are_no_agent_aliases() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let args = ["alias", "agent", "dev", "codex", "--model", "claude-haiku", "--effort", "low"];
    let refused = setup.af(chat, &args);
    assert_eq!(refused.code, Some(2));
    let hint = "af role set dev codex --model claude-haiku --effort low";
    assert!(refused.err.contains(hint), "{}", refused.err);
    let args = hint.split(' ').skip(1).collect::<Vec<_>>();
    assert_eq!(setup.af(chat, &args).code, Some(4));
    setup.approve_model_edit(chat, true);
    setup.af(chat, &args).ok();
    let made = setup.af(chat, &["new", "dev", "Parser"]).ok();
    assert!(made.contains("\tcodex\tclaude-haiku\tlow\tParser"), "{made}");
    let made = setup.af(chat, &["new", "dev", "Printer", "--model", "gpt-5"]).ok();
    assert!(made.contains("\tcodex\tgpt-5\t"), "{made}");

    // A role with the name of a connector does not replace it.
    setup.af(chat, &["role", "set", "opencode", "codex", "--effort", "low"]).ok();
    let made = setup.af(chat, &["new", "opencode", "Plain"]).ok();
    assert!(made.contains("\topencode\t"), "{made}");
}

#[test]
fn a_chat_can_save_and_share_a_helper_from_its_project_mirror() {
    let mut setup = Setup::with_approvals(true);
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let directory = PathBuf::from(setup.af(chat, &["alias", "--scripts-dir"]).ok().trim());
    assert_eq!(directory, setup.profile.join("p/project/agent-scripts"));
    let requests = setup.root.path().join(format!("env/{chat}.in"));
    setup.until("the adapter receives the helper directory", |_| {
        fs::read_to_string(&requests).unwrap_or_default().lines().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|message| {
                message["method"] == "session/new"
                    && message["params"]["cwd"] == json!(project)
                    && message["params"]["additionalDirectories"] == json!([directory])
            })
        })
    });
    let script = directory.join("check.sh");
    setup.run(chat, "sh", &["-c", "cat > \"$1\"", "sh", script.to_str().unwrap()], "printf 'helper\\n'\n").ok();
    setup.af(chat, &["alias", "path", "check", script.to_str().unwrap()]).ok();
    let linked = setup.link(chat, "check");
    assert_eq!(setup.run(chat, "sh", &[linked.to_str().unwrap()], "").ok(), "helper\n");

    let other_project = setup.root.path().join("other-project");
    fs::create_dir(&other_project).unwrap();
    let other = setup.chat(&other_project);
    let denied = setup.af(other, &["alias", "path", "check", script.to_str().unwrap()]);
    assert_eq!(denied.code, Some(4), "{}{}", denied.out, denied.err);
}

#[test]
fn a_path_outside_the_project_needs_approval_of_that_exact_alias() {
    let mut setup = Setup::with_approvals(true);
    let project = setup.project.clone();
    let chat = setup.chat(&project);
    let outside = setup.root.path().canonicalize().unwrap();
    fs::write(outside.join("secret"), "s").unwrap();
    fs::write(outside.join("other"), "o").unwrap();
    // A symlink in the project does not hide where it leads.
    std::os::unix::fs::symlink(outside.join("secret"), project.join("inside")).unwrap();

    let refused = setup.af(chat, &["alias", "path", "notes", "inside"]);
    assert_eq!(refused.code, Some(4), "{}{}", refused.out, refused.err);
    assert!(setup.alias_names(chat).is_empty());

    let pending = setup.owner("permissions.pending", json!({}));
    let request = &pending["requests"][0];
    assert_eq!(request["capability"], "aliases.set");
    let reason = request["reason"].as_str().unwrap();
    assert!(reason.contains("notes") && reason.contains("whole project"), "{reason}");
    assert!(reason.contains(outside.join("secret").to_str().unwrap()), "{reason}");
    let decision = json!({ "request_id": request["id"], "scope": request["scope"] });
    setup.owner("permissions.approve", decision);

    setup.af(chat, &["alias", "path", "notes", "inside"]).ok();
    let link = setup.link(chat, "notes");
    assert_eq!(fs::read_to_string(&link).unwrap(), "s");
    // Swapping the symlink later does not lead the alias elsewhere.
    fs::remove_file(project.join("inside")).unwrap();
    std::os::unix::fs::symlink(outside.join("other"), project.join("inside")).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "s");
    let changed = setup.af(chat, &["alias", "path", "notes", "inside"]);
    assert_eq!(changed.code, Some(4), "another target needs its own approval");
}

#[test]
fn the_user_sees_and_deletes_every_alias_in_the_project_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let root = scratch();
    let project = root.path().canonicalize().unwrap();
    let mut controller = Controller::production(None);
    let (first, second) = (
        controller.create_thread(akerflux::agents::AgentId::OpenCode, project.clone()),
        controller.create_thread(akerflux::agents::AgentId::OpenCode, project.clone()),
    );
    for (name, owner, audience) in [
        ("test", first, Audience::Project),
        ("own", second, Audience::Children),
    ] {
        let alias = Alias {
            name: name.into(),
            value: AliasValue::Command {
                command: "cargo test".into(),
            },
            audience,
            owner: Some(owner),
            project: project.clone(),
            set_at: u64::MAX / 2,
        };
        controller.set_alias(alias).unwrap();
    }
    controller.select(first);

    let ui = AppWindow::new().unwrap();
    let configs = Rc::new(VecModel::default());
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let _bridge = AppBridge::attach(&ui, Rc::new(RefCell::new(controller)), configs);
    let model = ui.global::<ProjectSettingsModel>();
    let names = || model.get_items().iter().map(|item| item.name.to_string()).collect::<Vec<_>>();
    model.invoke_open_scope("agent".into());
    model.invoke_select_tab(3);
    assert_eq!(names(), ["test"], "what this chat sees");
    model.invoke_open_scope(project.to_str().unwrap().into());
    model.invoke_select_tab(3);
    assert_eq!(names(), ["own", "test"]);
    let item = model.get_items().row_data(1).unwrap();
    assert_eq!(item.description, "cargo test");
    assert_eq!(
        item.origin,
        format!("Command · whole project · added by #{}", first.get())
    );
    model.invoke_remove(item.id);
    assert_eq!(model.get_error(), "");
    assert_eq!(names(), ["own"]);
    model.invoke_remove("*".into());
    assert_eq!(model.get_error(), "");
    assert!(names().is_empty(), "Delete all clears the project");
}

#[test]
fn aliases_survive_a_restart_until_they_are_wiped() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let (parent, other) = (setup.chat(&project), setup.chat(&project));
    setup.af(parent, &["alias", "path", "spec.md", "docs/spec.md"]).ok();
    setup.af(parent, &["alias", "cmd", "test", "cargo test"]).ok();
    setup.af(other, &["alias", "cmd", "lint", "cargo clippy"]).ok();
    assert!(setup.profile.join("p/project/aliases.json").is_file(), "kept in the profile");

    let mut restarted = Controller::production(None);
    restarted.open_aliases(&Profile::new(&setup.profile), Path::new(BIN));
    let kept = restarted.aliases().in_project(&project);
    let kept = kept.iter().map(|alias| alias.name.as_str()).collect::<Vec<_>>();
    assert_eq!(kept, ["lint", "spec.md", "test"]);

    let mixed = setup.af(parent, &["alias", "rm", "test", "--all"]);
    assert_eq!(mixed.code, Some(2), "{}", mixed.err);
    assert_eq!(setup.af(parent, &["alias", "rm", "--all"]).ok(), "2 removed\n");
    assert_eq!(setup.alias_names(parent), ["lint"], "a chat leaves the names of others");

    setup.af(parent, &["alias", "path", "spec.md", "docs/spec.md"]).ok();
    let link = setup.link(other, "spec.md");
    assert!(link.exists());
    let wiped = setup.owner("aliases.remove", json!({ "workspace": project, "all": true }));
    assert_eq!(wiped["count"], 2, "the user wipes the project");
    assert!(setup.alias_names(other).is_empty());
    assert!(!link.exists() && project.join("docs/spec.md").exists());
}
