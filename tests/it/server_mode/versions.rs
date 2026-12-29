//! A window, the CLI and the server update apart: replacing the server's file
//! leaves the running server as it is until it restarts.
use super::*;
use crate::support::isolated_command;
use std::os::unix::fs::PermissionsExt;

#[test]
fn a_running_server_goes_on_when_a_new_build_replaces_its_file() {
    // Beside the test binary, so a hard link needs no copy of it.
    let dir = tempfile::Builder::new().prefix("af-").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let program = dir.path().join("akerflux");
    if std::fs::hard_link(AKERFLUX, &program).is_err() {
        std::fs::copy(AKERFLUX, &program).unwrap();
    }
    let profile = dir.path().join("profile");
    let child = isolated_command(&program)
        .arg("--profile")
        .arg(&profile)
        .args(["host", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let host = Host { child, profile: profile.clone() };
    wait("the server socket", || profile.join("host.sock").exists());

    // The new build: another file renamed over the old one, as an update does.
    let new = dir.path().join("akerflux.new");
    std::fs::write(&new, format!("#!/bin/sh\nexec {AKERFLUX} \"$@\"\n")).unwrap();
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&new, &program).unwrap();

    let hello = Link::new(Route::Local(Profile::new(&profile))).connect().expect("the old server answers");
    // Agents, MCP and the tray start this path, so it must not end in " (deleted)".
    assert_eq!(hello.executable.as_deref(), Some(program.as_path()));
    let output = isolated_command(&program)
        .arg("--profile")
        .arg(&profile)
        .args(["--owner", "--json", "threads", "list"])
        .output()
        .unwrap();
    assert!(output.status.success(), "the new CLI works with the old server: {}", String::from_utf8_lossy(&output.stderr));
    drop(host);
}
