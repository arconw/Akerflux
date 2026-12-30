//! Whether a server starts with the system: read and changed from a window
//! through the server, and with `server startup` on the server's machine. A
//! fake `systemctl` and `loginctl` and a private config folder stand in for
//! the machine's own, and the running server never stops.
use super::*;
use akerflux::desktop_sync::{Call, call_as};
use akerflux::server_startup::Startup;
use std::os::unix::fs::PermissionsExt;

/// Fake tools first on PATH, and the server keeps that PATH.
fn machine(dir: &Path) -> Vec<(&'static str, String)> {
    let tools = dir.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let enabled = dir.join("enabled");
    for (name, body) in [
        (
            "systemctl",
            format!(
                "case \"$2\" in\n  is-enabled) if [ -e {0} ]; then echo enabled; else echo disabled; exit 1; fi ;;\n  \
                 enable) touch {0} ;;\n  disable) rm -f {0} ;;\nesac",
                enabled.display()
            ),
        ),
        ("loginctl", "echo yes".to_owned()),
    ] {
        let path = tools.join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho \"{name} $*\" >> {}/calls\n{body}\n", dir.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    vec![
        ("PATH", format!("{}:/usr/bin:/bin", tools.display())),
        ("AKERFLUX_NO_SHELL_ENV", "1".into()),
        ("XDG_CONFIG_HOME", dir.join("config").display().to_string()),
    ]
}

#[test]
fn a_window_changes_how_its_server_starts_without_stopping_it() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let env = machine(dir.path());
    let mut command = akerflux_command();
    command.envs(env.iter().map(|(name, value)| (name, value)));
    let child = command
        .arg("--profile")
        .arg(&profile)
        .args(["host", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let host = Host { child, profile: profile.clone() };
    wait("the server socket", || profile.join("host.sock").exists());
    let mut client = window(Route::Local(Profile::new(&profile)));
    pump(&mut client, "the server greeting", |c| c.remote_hello().is_some());
    let calls: akerflux::desktop_sync::Calls =
        std::sync::Arc::new(akerflux::link::LinkCalls::new(Route::Local(Profile::new(&profile))));

    let state: Startup = call_as(&*calls, Call::ServerStartup).unwrap();
    assert!(!state.system, "{state:?}");
    let state: Startup = call_as(&*calls, Call::ChooseServerStartup { system: true }).unwrap();
    // The test build has a window, so it starts with the desktop session.
    assert!(state.system && state.description.contains("tray"), "{state:?}");
    let entries = dir.path().join("config/autostart");
    let entry = std::fs::read_dir(&entries).unwrap().next().unwrap().unwrap().path();
    let text = std::fs::read_to_string(&entry).unwrap();
    assert!(text.contains("host\" \"start\" \"--tray\""), "{text}");
    assert!(text.contains(&profile.display().to_string()), "{text}");

    let state: Startup = call_as(&*calls, Call::ChooseServerStartup { system: false }).unwrap();
    assert!(!state.system);
    assert!(!entry.exists());
    let first = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.thread(first).is_some(), "the server goes on serving the window");

    // The CLI on the server's machine keeps the same choice.
    let cli = |args: &[&str]| {
        let mut command = akerflux_command();
        command.envs(env.iter().map(|(name, value)| (name, value)));
        let output = command.arg("--profile").arg(&profile).arg("--json").args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice::<Startup>(&output.stdout).unwrap()
    };
    assert!(!cli(&["server", "startup"]).system);
    assert!(!cli(&["server", "startup", "--apply"]).system, "an install keeps the user's choice");
    assert!(cli(&["server", "startup", "--system"]).system);
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap_or_default();
    assert!(!calls.contains("--now") && !calls.contains(" stop") && !calls.contains("restart"), "{calls}");
    drop(host);
}

#[test]
fn a_saved_ssh_connection_manages_startup_and_confirms_a_busy_server_stop() {
    use akerflux::server_connection as connection;

    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("remote profile");
    let other_profile = dir.path().join("other");
    let _other = Host::start(&other_profile);
    let release = dir.path().join("release");
    save_fixture_agent(&profile, format!("--mode prompt-marker --prompt-release-file {}", release.display()));

    let program = dir.path().join("remote akerflux");
    let mut script = String::from("#!/bin/sh\n");
    for (name, value) in machine(dir.path()) {
        script.push_str(&format!("export {name}={}\n", shell_words::quote(&value)));
    }
    script.push_str(&format!("exec {} \"$@\"\n", shell_words::quote(AKERFLUX)));
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = ServerTarget {
        host: "aftest".into(),
        program: program.display().to_string(),
        profile: profile.display().to_string(),
        ssh: sshd.ssh(),
        wsl: false,
    };
    let other_target = ServerTarget { profile: other_profile.display().to_string(), ..target.clone() };
    let _cleanup = StopProfileOnDrop(&profile);

    assert!(!connection::running(&target).unwrap());
    assert!(!connection::startup(&target, None).unwrap().system);
    assert!(connection::startup(&target, Some(true)).unwrap().system);
    assert!(!connection::startup(&other_target, None).unwrap().system);
    assert!(!connection::running(&target).unwrap(), "autostart changes take effect on the next start");
    connection::start(&target).unwrap();
    assert!(connection::running(&target).unwrap());

    let mut client = window(Route::Remote(target.clone()));
    let thread = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.send(thread, "busy turn"));
    pump(&mut client, "the running turn", |c| c.thread_state(thread) == "running");

    let reply = connection::stop(&target, None).unwrap();
    assert!(!reply.stopping);
    let instance = reply.instance.expect("the confirmation identifies the busy server");
    assert!(connection::running(&target).unwrap());
    assert!(connection::stop(&target, Some("different-instance")).is_err());
    assert!(connection::running(&target).unwrap());

    assert!(connection::stop(&target, Some(&instance)).unwrap().stopping);
    pump(&mut client, "the window to see the stop", |c| c.remote_lost().is_some());
    assert!(!connection::running(&target).unwrap());
    assert!(connection::startup(&target, None).unwrap().system);
    assert!(!connection::startup(&target, Some(false)).unwrap().system);
    assert!(!connection::running(&target).unwrap());

    connection::start(&target).unwrap();
    pump(&mut client, "the saved chat after restart", |c| c.thread(thread).is_some() && c.remote_lost().is_none());
    drop(client);
    assert!(connection::stop(&target, Some(&instance)).is_err(), "confirmation cannot stop a later instance");
    assert!(connection::stop(&target, None).unwrap().stopping, "idle servers stop immediately");
    assert!(!connection::running(&target).unwrap());
    assert!(connection::running(&other_target).unwrap());
}

struct StopProfileOnDrop<'a>(&'a Path);

impl Drop for StopProfileOnDrop<'_> {
    fn drop(&mut self) {
        let _ = akerflux_command().arg("--profile").arg(self.0)
            .args(["--owner", "host", "stop", "--wait"]).output();
    }
}
