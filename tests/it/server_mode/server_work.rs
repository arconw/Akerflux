//! An SSH window changes the server's repositories, scripts and issues, and
//! reads its files and folders, through calls to the server.
use super::*;
use akerflux::desktop_sync::{Call, FileTail, FolderListing, call_as};
use akerflux::git_panel::{Action, Repository};
use akerflux::scripts::{ScriptScope, ScriptStore, ScriptUpdate};

#[test]
fn an_ssh_window_works_on_the_servers_repository_scripts_files_and_issues() {
    let dir = scratch();
    let Some(sshd) = Sshd::start(dir.path()) else {
        eprintln!("skipped: no private sshd");
        return;
    };
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(&project).status().unwrap().success());
    std::fs::write(project.join("notes.txt"), "first line\n").unwrap();
    let _host = Host::start(&profile);
    let mut client = window(Route::Remote(ServerTarget {
        host: "aftest".into(),
        program: AKERFLUX.into(),
        profile: profile.display().to_string(),
        ssh: sshd.ssh(),
        wsl: false,
    }));
    pump(&mut client, "the server greeting", |c| c.remote_hello().is_some());
    let calls = client.ssh_calls().unwrap();

    // Git panel: status, a file diff and staging run in the server's repository.
    let repo = Repository::open_via(&project, Some(calls.clone())).unwrap();
    let snapshot = repo.snapshot().unwrap();
    let change = snapshot.files.iter().find(|change| change.path == "notes.txt").unwrap().clone();
    assert!(!repo.file_diff(&change).unwrap().lines.is_empty());
    repo.execute(Action::Stage(change)).unwrap();
    assert_eq!(repo.snapshot().unwrap().staged_count, 1);
    let staged = Command::new("git").arg("-C").arg(&project).args(["diff", "--cached", "--name-only"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "notes.txt");

    // Scripts: the window's editor writes the server's script files.
    let scripts = ScriptStore::remote(calls.clone());
    scripts.add(&ScriptScope::Global, "remote", "", "echo from-window", false).unwrap();
    let update = ScriptUpdate { command: Some("echo edited".into()), ..Default::default() };
    scripts.edit(&ScriptScope::Global, "remote", update).unwrap();
    let saved = ScriptStore::new(&profile).list(None).unwrap();
    assert!(saved.iter().any(|scoped| scoped.script.command == "echo edited"));

    // Script output and other server files are read in parts.
    let log = dir.path().join("server.log");
    std::fs::write(&log, "older\nnewest line\n").unwrap();
    let tail: FileTail = call_as(&*calls, Call::ReadTail { path: log, end: None, limit: 12 }).unwrap();
    assert_eq!(String::from_utf8_lossy(&tail.bytes), "newest line\n");

    // Folders: a window over SSH chooses a chat's folder among the server's.
    let folders: FolderListing = call_as(&*calls, Call::Folders { path: dir.path().to_owned() }).unwrap();
    assert!(folders.folders.iter().any(|name| name == "project"), "{folders:?}");
    assert_eq!(folders.parent.as_deref(), dir.path().canonicalize().unwrap().parent());
    let home: FolderListing = call_as(&*calls, Call::Folders { path: "~".into() }).unwrap();
    assert_eq!(home.path, home.home);

    // Issues: enable, create and list on the server.
    client.change_issues(|store| store.configure(&project, Some(true), None, true)).unwrap();
    let change = akerflux::issues::Change { title: Some("From the window".into()), ..Default::default() };
    client.change_issues(|store| store.create(&project, &change)).unwrap();
    let mut reader = window(Route::Local(Profile::new(&profile)));
    pump(&mut reader, "the server greeting", |c| c.remote_hello().is_some());
    let listing = reader.issues().list(&project, &mut akerflux::issues::Cache::new());
    assert!(format!("{listing:?}").contains("From the window"), "{listing:?}");
}
