//! A window that loses its server: Exit Akerflux closes it, any other loss
//! keeps it open with the reason, and it reconnects without waiting on a
//! machine that does not answer. A reconnect never starts a stopped server;
//! Start the server does, through its systemd unit when it has one. A server
//! that gets SIGTERM or SIGINT saves and stops as `host stop` does.

use super::*;
use std::os::unix::fs::PermissionsExt;

fn local_window(profile: &Path) -> Controller {
    let mut controller = window(Route::Local(Profile::new(profile)));
    pump(&mut controller, "the server greeting", |c| c.remote_hello().is_some());
    controller
}

#[test]
fn exit_akerflux_closes_the_windows_of_its_server() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let mut host = Host::start(&profile);
    let mut first = local_window(&profile);
    let mut second = local_window(&profile);
    // Exit Akerflux of the tray, from the command line.
    let output = akerflux_command()
        .arg("--profile")
        .arg(&profile)
        .args(["--owner", "host", "stop", "--exit"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    pump(&mut first, "the exit notice", Controller::remote_exiting);
    pump(&mut second, "the exit notice in the other window", Controller::remote_exiting);
    wait("the server to stop", || host.child.try_wait().ok().flatten().is_some());
    // A window that missed the notice finds this and closes instead of asking.
    let marker = Profile::new(&profile).exit_marker_path();
    assert!(marker.exists());
    drop(host);
    let _host = Host::start(&profile);
    assert!(!marker.exists(), "a starting server forgets the exit");
}

#[test]
fn a_killed_server_leaves_its_window_open_until_it_is_back() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let mut host = Host::start(&profile);
    let mut client = local_window(&profile);
    host.child.kill().unwrap();
    host.child.wait().unwrap();
    pump(&mut client, "the lost server", |c| c.remote_lost().is_some());
    assert!(!client.remote_exiting(), "only Exit Akerflux closes the window");
    assert!(!Profile::new(&profile).exit_marker_path().exists());
    // What Start the server does: start it, then connect at once.
    let _ = std::fs::remove_file(profile.join("host.sock"));
    let _host = Host::start(&profile);
    client.reconnect_now();
    pump(&mut client, "the server again", |c| c.remote_lost().is_none());
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.rename(id, "after the restart"));
}

/// `systemctl --user stop` and a shutdown send SIGTERM; Ctrl+C sends SIGINT.
#[test]
fn a_server_saves_and_stops_as_host_stop_does_on_sigterm_and_sigint() {
    for signal in ["-TERM", "-INT"] {
        let dir = scratch();
        let profile = dir.path().join("profile");
        let mut host = Host::start(&profile);
        let mut client = local_window(&profile);
        let id = client.create_thread(AgentId::OpenCode, dir.path());
        assert!(client.rename(id, "kept"));
        let sent = Command::new("kill").arg(signal).arg(host.child.id().to_string()).status().unwrap();
        assert!(sent.success());
        let mut status = None;
        wait("the server to stop", || {
            status = host.child.try_wait().unwrap();
            status.is_some()
        });
        let status = status.unwrap();
        assert_eq!(status.code(), Some(0), "{signal}: the server ended with {status:?}");
        assert!(!profile.join("host.sock").exists(), "{signal}: the socket goes");
        pump(&mut client, "the lost server", |c| c.remote_lost().is_some());
        assert!(!client.remote_exiting(), "a stop, not Exit Akerflux");
        let chat = Profile::new(&profile).store().load().expect("the saved state").into_chat();
        let thread = chat.threads.iter().find(|thread| thread.id == id).expect("the chat is saved");
        assert_eq!(thread.title, "kept", "{signal}");
    }
}

#[test]
fn a_window_keeps_responding_while_its_machine_does_not_answer() {
    let dir = scratch();
    // An SSH that hangs as one to a machine that is off.
    let ssh = dir.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nsleep 5\necho 'ssh: connect to host offline port 22: Connection timed out' >&2\nexit 255\n").unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let route = Route::Ssh(SshTarget { host: "offline".into(), ssh: vec![ssh.display().to_string()], ..SshTarget::default() });
    let mut link = Link::new(route.clone());
    link.start_lost("could not reach the server offline".into());
    let calls: akerflux::desktop_sync::Calls = std::sync::Arc::new(akerflux::link::LinkCalls::new(route));
    let mut client = Controller::remote(Box::new(link), UiSettings::default(), VoiceSettings::default(), false, Some(calls));
    client.reconnect_now();
    let started = Instant::now();
    let mut attempting = false;
    let mut slowest = Duration::ZERO;
    while started.elapsed() < Duration::from_secs(7) {
        let before = Instant::now();
        client.poll();
        slowest = slowest.max(before.elapsed());
        attempting |= client.remote_reconnecting();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(slowest < Duration::from_millis(500), "a poll took {slowest:?}");
    assert!(attempting, "the attempt runs in the background");
    let reason = client.remote_lost().unwrap_or_default().to_owned();
    assert!(reason.contains("Connection timed out"), "the newest reason is shown: {reason}");
}

#[test]
fn the_app_icon_only_starts_the_server_for_a_waiting_window() {
    let dir = scratch();
    let profile = dir.path().join("profile");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let server = Profile::new(&profile);
    std::fs::create_dir_all(server.dir()).unwrap();
    // This test stands in for the window that waits.
    std::fs::write(server.waiting_window_path(std::process::id()), "").unwrap();
    // A window that ended long ago left its mark too.
    std::fs::write(server.waiting_window_path(i32::MAX as u32), "").unwrap();
    let output = akerflux_command()
        .env("AKERFLUX_PROFILE", &profile)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("AKERFLUX_NO_SHELL_ENV", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let started = akerflux::host::reachable(&server);
    let _ = akerflux_command().arg("--profile").arg(&profile).args(["--owner", "host", "stop", "--wait"]).output();
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("the window that waited for it reconnects"), "{stderr}");
    assert!(started, "the server runs");
    assert!(!server.waiting_window_path(i32::MAX as u32).exists(), "a dead window's mark goes");
}

#[test]
fn a_reconnect_leaves_a_stopped_server_alone_and_start_uses_its_unit() {
    let dir = scratch();
    let profile = dir.path().join("remote");
    let (home, tools, config) = (dir.path().join("home"), dir.path().join("tools"), dir.path().join("config"));
    let calls = dir.path().join("calls");
    for folder in [&home, &tools] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let script = |path: &Path, body: String| {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    // systemd as far as this server goes: `start` starts the server, without
    // a tray and away from the session bus of this desktop.
    let quote = |path: &Path| format!("'{}'", path.display());
    script(
        &tools.join("systemctl"),
        format!(
            "echo \"$*\" >> {calls}\nif [ \"$2\" = start ]; then\n  env -u XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
             {program} --profile {profile} host start </dev/null >/dev/null 2>&1 &\nfi",
            calls = quote(&calls),
            program = quote(Path::new(AKERFLUX)),
            profile = quote(&profile)
        ),
    );
    let tray = akerflux::build_info::BuildInfo::current().kind == "desktop";
    let unit = akerflux::server_startup::unit_name(&profile);
    let units = config.join("systemd/user");
    std::fs::create_dir_all(&units).unwrap();
    let mut words = vec![AKERFLUX.to_owned(), "--profile".into(), profile.display().to_string(), "host".into(), "start".into()];
    if tray {
        words.push("--tray".into());
    }
    let line = words.iter().map(|word| format!("\"{word}\"")).collect::<Vec<_>>().join(" ");
    std::fs::write(units.join(format!("{unit}.service")), format!("[Service]\nExecStart={line}\n")).unwrap();
    // An SSH that runs the command here, as a non-interactive session would.
    let ssh = dir.path().join("ssh");
    script(
        &ssh,
        format!(
            "for word; do last=$word; done\nexec env -i HOME={} PATH={}:/usr/bin:/bin XDG_CONFIG_HOME={} AKERFLUX_NO_SHELL_ENV=1 sh -c \"$last\"",
            quote(&home),
            quote(&tools),
            quote(&config)
        ),
    );
    let target = SshTarget {
        host: "laptop".into(),
        program: AKERFLUX.into(),
        profile: profile.display().to_string(),
        ssh: vec![ssh.display().to_string()],
    };
    let mut host = Host::start(&profile);
    let mut client = window(Route::Ssh(target));
    pump(&mut client, "the hello over SSH", |c| c.remote_hello().is_some());

    let stopped = akerflux_command().arg("--profile").arg(&profile).args(["--owner", "host", "stop", "--wait"]).output().unwrap();
    assert!(stopped.status.success(), "{}", String::from_utf8_lossy(&stopped.stderr));
    wait("the server to stop", || host.child.try_wait().ok().flatten().is_some());
    pump(&mut client, "the lost server", |c| c.remote_lost().is_some());
    // Reconnects every 3 seconds find no server and start none.
    let server = Profile::new(&profile);
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        client.poll();
        assert!(!akerflux::host::reachable(&server), "a reconnect started the stopped server");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(client.remote_lost().is_some());
    assert!(!calls.exists(), "nothing asked systemd to start it");

    client.start_server_now();
    pump(&mut client, "the server started by Start the server", |c| c.remote_lost().is_none());
    let asked = std::fs::read_to_string(&calls).unwrap_or_default();
    assert!(asked.lines().any(|line| line == format!("--user start {unit}.service")), "{asked}");
    let id = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.rename(id, "after Start the server"));
    drop(client);
    let stopped = akerflux_command().arg("--profile").arg(&profile).args(["--owner", "host", "stop", "--wait"]).output().unwrap();
    assert!(stopped.status.success(), "{}", String::from_utf8_lossy(&stopped.stderr));
}
