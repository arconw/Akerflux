//! A window of a server in WSL, through a stand-in for wsl.exe that runs the
//! command here the way the distribution would.
use super::*;
use akerflux::server_connection as connection;
use std::os::unix::fs::PermissionsExt;

/// The stand-in for wsl.exe and the home folder of its distribution, which
/// is called "Ubuntu".
struct Distro {
    wsl: PathBuf,
    home: PathBuf,
    tools: PathBuf,
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn quote(path: &Path) -> String {
    shell_words::quote(&path.display().to_string()).into_owned()
}

impl Distro {
    fn new(dir: &Path) -> Self {
        let distro = Self { wsl: dir.join("wsl.exe"), home: dir.join("home"), tools: dir.join("tools") };
        std::fs::create_dir_all(&distro.home).unwrap();
        std::fs::create_dir_all(&distro.tools).unwrap();
        script(
            &distro.wsl,
            &format!(
                "[ \"$1\" = -d ] && [ \"$2\" = Ubuntu ] && [ \"$3\" = --exec ] || \
                 {{ echo 'There is no distribution with the supplied name.'; exit 255; }}\n\
                 shift 3\n\
                 exec env -i HOME={} PATH={}:/usr/bin:/bin AKERFLUX_NO_SHELL_ENV=1 AKERFLUX_NO_SKILL_PARTS=1 \"$@\"",
                quote(&distro.home),
                quote(&distro.tools),
            ),
        );
        // Never the systemd of this computer.
        script(&distro.tools.join("systemctl"), "exit 1");
        distro
    }

    fn target(&self, program: &str, profile: &Path) -> ServerTarget {
        ServerTarget {
            host: "Ubuntu".into(),
            program: program.into(),
            profile: profile.display().to_string(),
            ssh: vec![self.wsl.display().to_string()],
            wsl: true,
        }
    }

    /// The process that keeps the distribution running, as it noted itself.
    fn keeper(&self) -> Option<u32> {
        std::fs::read_dir(self.home.join(".cache")).ok()?.flatten().find_map(|entry| {
            let name = entry.file_name();
            name.to_string_lossy()
                .starts_with("akerflux-keep-")
                .then(|| std::fs::read_to_string(entry.path()).ok()?.trim().parse().ok())?
        })
    }
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit(')').next().is_some_and(|rest| !rest.trim_start().starts_with('Z')))
}

struct Stop<'a>(&'a Path);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        let _ = akerflux_command().arg("--profile").arg(self.0).args(["--owner", "host", "stop", "--wait"]).output();
    }
}

#[test]
fn a_wsl_window_starts_the_server_and_keeps_the_distribution_while_it_runs() {
    let dir = scratch();
    let distro = Distro::new(dir.path());
    let profile = dir.path().join("profile");
    save_fixture_agent(&profile, String::new());
    let _cleanup = Stop(&profile);
    let target = distro.target(AKERFLUX, &profile);

    assert!(connection::installed(&target).unwrap());
    assert!(!connection::running(&target).unwrap());
    let mut client = window(Route::Remote(target.clone()));
    pump(&mut client, "the hello through wsl.exe", |c| c.remote_hello().is_some());
    assert_eq!(client.server_name().as_deref(), Some("Ubuntu (WSL)"));
    let thread = client.create_thread(AgentId::OpenCode, dir.path());
    assert!(client.send(thread, "first task"));
    pump(&mut client, "the reply", |c| has_text(c, thread, "first task") && c.thread_state(thread) == "idle");

    wait("a process that keeps the distribution", || distro.keeper().is_some_and(alive));
    let first = distro.keeper().unwrap();
    drop(client);
    assert!(connection::running(&target).unwrap(), "the server goes on without a window");
    assert!(alive(first), "and so does its distribution");

    // The next window takes the keeping over; there is one at a time.
    let mut second = window(Route::Remote(target.clone()));
    pump(&mut second, "the chat in a new window", |c| c.thread(thread).is_some());
    wait("one keeper", || distro.keeper().is_some_and(|pid| pid != first && alive(pid)) && !alive(first));
    let second_keeper = distro.keeper().unwrap();
    drop(second);

    assert!(connection::stop(&target, None).unwrap().stopping);
    wait("the distribution to be let go", || !alive(second_keeper));
}

#[test]
fn a_distribution_without_akerflux_gets_a_server_from_the_release() {
    let dir = scratch();
    let distro = Distro::new(dir.path());
    let profile = dir.path().join("profile");
    let _cleanup = Stop(&profile);
    // A release file whose program is this build, and a curl that fetches it.
    let release = dir.path().join("release");
    let unpacked = release.join("unpacked");
    std::fs::create_dir_all(&unpacked).unwrap();
    script(&unpacked.join("akerflux"), &format!("exec {} \"$@\"", quote(Path::new(AKERFLUX))));
    let packed = release.join("server.tar.gz");
    let status = Command::new("tar").arg("-czf").arg(&packed).arg("-C").arg(&unpacked).arg("akerflux").status().unwrap();
    assert!(status.success());
    let asked = dir.path().join("downloads");
    script(
        &distro.tools.join("curl"),
        &format!("[ \"$1\" = -fsSL ] && [ \"$3\" = -o ] || exit 2\necho \"$2\" >> {}\ncp {} \"$4\"", quote(&asked), quote(&packed)),
    );

    let target = distro.target("", &profile);
    assert!(!connection::installed(&target).unwrap(), "a distribution without Akerflux");
    let elsewhere = ServerTarget { host: "Debian".into(), ..target.clone() };
    let error = connection::installed(&elsewhere).unwrap_err();
    assert!(error.contains("no distribution"), "wsl.exe says why on its output: {error}");

    let report = akerflux::server_install::install_in_wsl(&target).unwrap();
    let url = std::fs::read_to_string(&asked).unwrap();
    assert!(
        url.trim().starts_with("https://github.com/") && url.contains("/releases/latest/download/akerflux-server-"),
        "{url}"
    );
    assert!(distro.home.join(".local/bin/akerflux").is_file(), "{report:?}");
    assert!(connection::installed(&target).unwrap());
    assert!(connection::running(&target).unwrap(), "{report:?}");
    wait("a process that keeps the distribution", || distro.keeper().is_some_and(alive));
    let keeper = distro.keeper().unwrap();

    let mut client = window(Route::Remote(target.clone()));
    pump(&mut client, "the installed server", |c| c.remote_hello().is_some());
    drop(client);
    assert!(connection::stop(&target, None).unwrap().stopping);
    let keeper_now = distro.keeper().unwrap();
    wait("the distribution to be let go", || !alive(keeper) && !alive(keeper_now));
}
