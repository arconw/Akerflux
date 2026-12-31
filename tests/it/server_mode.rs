//! Akerflux as a server with windows as clients (issue 21). The acceptance
//! scenario: a window starts a turn and queues the next message, the window
//! goes away, the server finishes the turn and runs the queue, and a new
//! window finds the whole history. Plus the same link over SSH when a private
//! sshd can run here, and installing and updating a server over SSH. A
//! build that does not start is covered by the unit tests of `server_install`.

use crate::support::{akerflux_command, owner_call, scratch};
use akerflux::agents::AgentId;
use akerflux::api::Profile;
use akerflux::app::{Controller, RemoteLink};
use akerflux::domain::ThreadId;
use akerflux::link::{Link, Route, ServerTarget};
use akerflux::store::{AgentSetting, AgentSettings, PersistedState, Store, UiSettings};
use akerflux::voice::VoiceSettings;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FIXTURE: &str = env!("CARGO_BIN_EXE_acp-fixture");
const AKERFLUX: &str = env!("CARGO_BIN_EXE_akerflux");
const TIMEOUT: Duration = Duration::from_secs(30);

struct Host {
    child: Child,
    profile: PathBuf,
}

impl Host {
    fn start(profile: &Path) -> Self {
        let child = akerflux_command()
            .arg("--profile")
            .arg(profile)
            .args(["host", "start"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the server");
        let host = Self { child, profile: profile.to_path_buf() };
        wait("the server socket", || profile.join("host.sock").exists());
        host
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = akerflux_command()
            .arg("--profile")
            .arg(&self.profile)
            .args(["--owner", "host", "stop"])
            .output();
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn save_fixture_agent(profile: &Path, args: String) {
    let mut state = PersistedState::empty(UiSettings::default());
    state.agents = AgentSettings {
        agents: vec![AgentSetting {
            id: "opencode".into(),
            enabled: true,
            command: FIXTURE.into(),
            args,
            ..Default::default()
        }],
        ..Default::default()
    };
    Store::new(profile.join("state.json")).save(&state).expect("seed the fixture agent");
}

/// A window's controller with both of its connections, as the desktop makes it.
fn window(route: Route) -> Controller {
    window_with_link(route, |link| Box::new(link))
}

fn window_with_link(route: Route, wrap: impl FnOnce(Link) -> Box<dyn RemoteLink>) -> Controller {
    let calls: akerflux::desktop_sync::Calls = std::sync::Arc::new(akerflux::link::LinkCalls::new(route.clone()));
    let local = matches!(route, Route::Local(_));
    let mut link = Link::new(route);
    let hello = link.connect().expect("the window reaches the server");
    Controller::remote(wrap(link), hello.ui.unwrap_or_default(), VoiceSettings::default(), local, Some(calls))
}

fn pump(controller: &mut Controller, what: &str, mut done: impl FnMut(&Controller) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        controller.poll();
        if done(controller) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn has_text(controller: &Controller, thread: ThreadId, text: &str) -> bool {
    controller
        .thread(thread)
        .is_some_and(|thread| thread.messages.iter().any(|message| message.text.contains(text)))
}

#[test]
fn the_server_finishes_work_without_a_window_and_a_new_window_sees_it() {
    let scratch = scratch();
    let profile = scratch.path().join("profile");
    let workspace = scratch.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let release = scratch.path().join("release");
    save_fixture_agent(
        &profile,
        format!("--mode prompt-marker --prompt-release-file {}", release.display()),
    );
    let _host = Host::start(&profile);

    let mut first = window(Route::Local(Profile::new(&profile)));
    pump(&mut first, "the hello", |controller| controller.remote_hello().is_some());
    let thread = first.create_thread(AgentId::OpenCode, &workspace);
    assert_ne!(thread.get(), 0, "the server made the chat");
    assert!(first.send(thread, "first task"), "the server took the message");
    pump(&mut first, "the turn to start", |controller| controller.thread_state(thread) != "idle");
    // The server says what the turn does; this agent reports nothing yet.
    pump(&mut first, "the indicator phrase", |controller| {
        ["In the flux…", "Doing its thing…"].contains(&controller.working_phrase(thread))
    });
    assert!(first.send(thread, "second task"), "the server queued the message");
    pump(&mut first, "the queue in the window", |controller| {
        controller.thread(thread).is_some_and(|thread| thread.queue.len() == 1)
    });
    // The window goes away in the middle of the turn.
    drop(first);

    std::fs::write(&release, b"go").unwrap();
    wait("both turns on the server", || {
        let (_, value) = owner_call(&profile, "threads.read", json!({ "thread": thread.get() }));
        let text = value.to_string();
        text.contains("slow-reply:first task") && text.contains("slow-reply:second task")
            && value["state"] == "idle"
    });

    let mut second = window(Route::Local(Profile::new(&profile)));
    pump(&mut second, "the chat in a new window", |controller| controller.thread(thread).is_some());
    second.select(thread);
    pump(&mut second, "the whole history", |controller| {
        ["first task", "second task", "slow-reply:first task", "slow-reply:second task"]
            .iter()
            .all(|text| has_text(controller, thread, text))
            && controller.thread(thread).is_some_and(|thread| thread.queue.is_empty())
    });
    assert_eq!(second.thread_state(thread), "idle");
}

/// A private sshd on a free local port with its own keys, so nothing in
/// ~/.ssh is used or changed. Its sessions have a config folder of their own.
struct Sshd {
    child: Child,
    config: PathBuf,
}

impl Sshd {
    fn start(dir: &Path) -> Option<Self> {
        let sshd = Path::new("/usr/sbin/sshd");
        if !sshd.exists() || which("ssh-keygen").is_none() || which("ssh").is_none() {
            return None;
        }
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
            listener.local_addr().ok()?.port()
        };
        for key in ["host_key", "client_key"] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(dir.join(key))
                .status()
                .ok()?;
            if !status.success() {
                return None;
            }
        }
        std::fs::copy(dir.join("client_key.pub"), dir.join("authorized_keys")).ok()?;
        let d = dir.display();
        std::fs::write(
            dir.join("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host_key\nAuthorizedKeysFile {d}/authorized_keys\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication yes\n\
                 StrictModes no\nPidFile {d}/sshd.pid\n\
                 SetEnv XDG_CONFIG_HOME={d}/config\n"
            ),
        )
        .ok()?;
        std::fs::write(
            dir.join("ssh_config"),
            format!(
                "Host aftest\n  HostName 127.0.0.1\n  Port {port}\n  IdentityFile {d}/client_key\n  IdentitiesOnly yes\n\
                 \x20 UserKnownHostsFile {d}/known_hosts\n  StrictHostKeyChecking accept-new\n  BatchMode yes\n"
            ),
        )
        .ok()?;
        let child = Command::new(sshd)
            .args(["-D", "-f"])
            .arg(dir.join("sshd_config"))
            .arg("-E")
            .arg(dir.join("sshd.log"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let sshd = Self { child, config: dir.join("ssh_config") };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let ok = Command::new("ssh")
                .arg("-F")
                .arg(&sshd.config)
                .args(["aftest", "true"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if ok {
                return Some(sshd);
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn ssh(&self) -> Vec<String> {
        vec!["ssh".into(), "-F".into(), self.config.display().to_string()]
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|path| path.is_file())
}

#[test]
fn a_window_over_ssh_starts_the_server_there_and_keeps_its_chats() {
    let scratch = scratch();
    let Some(sshd) = Sshd::start(scratch.path()) else {
        eprintln!("skipped: no sshd to run here");
        return;
    };
    let profile = scratch.path().join("remote");
    let workspace = scratch.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    save_fixture_agent(&profile, "--mode slow-turn".into());
    let target = ServerTarget {
        host: "aftest".into(),
        program: AKERFLUX.into(),
        profile: profile.display().to_string(),
        ssh: sshd.ssh(),
        wsl: false,
    };
    // The relay starts the server; nothing listens on the network.
    let mut first = window(Route::Remote(target.clone()));
    pump(&mut first, "the hello over SSH", |controller| controller.remote_hello().is_some());
    assert!(profile.join("host.sock").exists());
    let thread = first.create_thread(AgentId::OpenCode, &workspace);
    assert!(first.send(thread, "over ssh"));
    drop(first);
    wait("the turn on the server", || {
        let (_, value) = owner_call(&profile, "threads.read", json!({ "thread": thread.get() }));
        value.to_string().contains("slow-reply:over ssh") && value["state"] == "idle"
    });
    let mut second = window(Route::Remote(target));
    pump(&mut second, "the chat", |controller| controller.thread(thread).is_some());
    second.select(thread);
    pump(&mut second, "the history over SSH", |controller| has_text(controller, thread, "slow-reply:over ssh"));
    drop(second);
    let stopped = akerflux_command().arg("--profile").arg(&profile).args(["--owner", "host", "stop", "--wait"]).output().unwrap();
    assert!(stopped.status.success(), "{}", String::from_utf8_lossy(&stopped.stderr));
}

#[test]
fn a_server_installs_over_ssh_and_updates_the_same_way() {
    let scratch = scratch();
    let Some(sshd) = Sshd::start(scratch.path()) else {
        eprintln!("skipped: no sshd to run here");
        return;
    };
    let program = scratch.path().join("bin/akerflux");
    let profile = scratch.path().join("remote");
    let ssh = sshd.ssh().join(" ");
    let server = |args: &[&str]| {
        akerflux_command()
            .env("AKERFLUX_SSH", &ssh)
            .arg("--json")
            .arg("server")
            .args(args)
            .arg("aftest")
            .arg("--program")
            .arg(&program)
            .arg("--remote-profile")
            .arg(&profile)
            .output()
            .expect("run akerflux server")
    };
    let installed = server(&["install", "--from", "copy"]);
    assert!(installed.status.success(), "{}", String::from_utf8_lossy(&installed.stderr));
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(scratch.path().join("bin/akerflux.install.json")).unwrap()).unwrap();
    assert_eq!(record["method"], "copy");
    assert!(record["build"]["commit"].is_string());
    assert!(profile.join("host.sock").exists(), "the install started the server");
    // The test build has a window, so the install adds an autostart entry: here.
    assert_eq!(std::fs::read_dir(scratch.path().join("config/autostart")).unwrap().count(), 1);

    let updated = server(&["update"]);
    assert!(updated.status.success(), "{}", String::from_utf8_lossy(&updated.stderr));
    assert!(String::from_utf8_lossy(&updated.stdout).contains("the server answers with build"));

    let stopped = akerflux_command().arg("--profile").arg(&profile).args(["--owner", "host", "stop", "--wait"]).output().unwrap();
    assert!(stopped.status.success(), "{}", String::from_utf8_lossy(&stopped.stderr));
}

mod continuity;
mod lost;
mod parity;
mod server_agents;
mod server_work;
mod startup;
mod versions;
mod wsl;
