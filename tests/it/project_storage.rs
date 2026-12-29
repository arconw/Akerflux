//! Roles, notes and the `.akerflux` folder that a project gives its subagents.

use crate::agent_tooling::Setup;
use crate::support::scratch;
use akerflux::api::Profile;
use akerflux::app::Controller;
use akerflux::project_storage::{ModelSetup, Origin, ProjectStorage, Review, Role};
use akerflux::ui::{AppBridge, AppWindow, ProjectSettingsModel, SetupRow};
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn role(name: &str, rules: &str) -> Role {
    Role {
        name: name.into(),
        setups: vec![ModelSetup { connector: "codex".into(), model: Some("gpt-5".into()), effort: None }],
        rules: rules.into(),
        origin: Origin::Profile,
    }
}

/// A profile, a project and their storage, all in a temporary folder.
fn storage() -> (tempfile::TempDir, PathBuf, ProjectStorage) {
    let root = scratch();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    let storage = ProjectStorage::open(&root.path().join("profile/p")).unwrap();
    (root, project, storage)
}

fn write(project: &Path, file: &str, text: &str) {
    let path = project.join(".akerflux").join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn approve(storage: &mut ProjectStorage, project: &Path, file: &str) {
    let contents = storage.read(project);
    let found = contents.files.iter().find(|found| found.file == file).unwrap();
    storage.approve(project, file, &found.hash).unwrap();
}

#[test]
fn a_role_and_the_notes_reach_a_new_child_with_its_first_message_only() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let args = ["role", "set", "dev", "codex", "--model", "gpt-5", "--effort", "high", "Never push."];
    assert_eq!(setup.af(lead, &args).code, Some(4));
    setup.approve_model_edit(lead, true);
    let set = setup.af(lead, &args).ok();
    assert_eq!(set, "dev\tcodex, gpt-5, high\tprofile\n");
    setup.af(lead, &["note", "add", "The build needs fontconfig."]).ok();
    assert_eq!(setup.af(lead, &["note"]).ok(), "The build needs fontconfig.\tprofile\n");
    assert!(!project.join(".akerflux").exists(), "nothing is written into the project");

    let made = setup.af(lead, &["new", "dev", "Parser", "Fix the parser"]).ok();
    let fields = made.lines().next().unwrap().split('\t').collect::<Vec<_>>();
    assert_eq!(fields[1..], ["started", "codex", "gpt-5", "high", "Parser"], "{made}");
    let child = fields[0].parse::<u64>().unwrap();
    setup.af(lead, &["wait", fields[0]]).ok();
    setup.af(lead, &["send", fields[0], "And the printer"]).ok();
    setup.af(lead, &["wait", fields[0]]).ok();
    let prompts = setup.prompts(child);
    let first = &prompts[0];
    assert!(first.starts_with("Fix the parser"), "{first}");
    assert!(first.contains("Never push.") && first.contains("- The build needs fontconfig."), "{first}");
    assert!(!prompts[1].contains("Never push."), "{}", prompts[1]);

    let refused = setup.af(child, &["note", "add", "From a child"]);
    assert_ne!(refused.code, Some(0));
    assert!(refused.err.contains("subagent"), "{}", refused.err);
    setup.af(child, &["note"]).ok();

    assert_eq!(setup.af(lead, &["role", "rm", "dev"]).ok(), "dev\tremoved\n");
    let gone = setup.af(lead, &["new", "dev", "Parser"]);
    assert_eq!(gone.code, Some(2), "{}", gone.err);
}

#[test]
fn allow_all_needs_model_approval_until_the_user_trusts_the_chat() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let role = ["role", "set", "dev", "codex", "--model", "gpt-5"];
    assert_eq!(setup.af(lead, &role).code, Some(4));
    setup.approve_model_edit(lead, false);
    setup.af(lead, &role).ok();

    setup.af(lead, &["role", "set", "dev", "--keep-models", "Build first."]).ok();
    assert!(setup.af(lead, &["role", "dev"]).ok().contains("gpt-5"));
    let group = ["group", "set", "pair", "dev", "--setup", "codex, gpt-5"];
    assert_eq!(setup.af(lead, &group).code, Some(4));
    setup.approve_model_edit(lead, true);
    setup.af(lead, &group).ok();
    setup.af(lead, &["group", "set", "pair", "dev", "--no-models"]).ok();
    setup.af(lead, &["role", "set", "dev", "codex", "--model", "gpt-5-mini"]).ok();

    let child = setup.child(lead, "Child");
    let other = ["role", "set", "dev", "codex", "--model", "gpt-5"];
    assert_eq!(setup.af(child, &other).code, Some(4));
    assert!(setup.af(lead, &["role", "dev"]).ok().contains("gpt-5-mini"));
}

#[test]
fn a_project_without_notes_adds_nothing_and_a_single_agent_never_hears_of_it() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let id = |line: String| line.split('\t').next().unwrap().to_owned();
    let plain = id(setup.af(lead, &["new", "codex", "Plain", "Do it"]).ok());
    setup.af(lead, &["wait", &plain]).ok();
    let before = setup.prompts(plain.parse().unwrap()).remove(0);
    assert!(!before.contains("Notes for") && !before.contains("role in this project"), "{before}");

    setup.owner("storage.set_role", json!({"workspace":project, "name":"dev", "connector":"codex", "rules":"Never push."}));
    setup.af(lead, &["note", "add", "A note of the project"]).ok();
    let other = setup.chat(&project);
    setup.owner("threads.send", json!({ "thread": other, "text": "Fix a typo" }));
    setup.until("the prompt", |setup| !setup.prompts(other).is_empty());
    let prompt = setup.prompts(other).remove(0);
    assert!(!prompt.contains("A note of the project") && !prompt.contains("Never push"), "{prompt}");
    let help = setup.af(other, &["help"]).ok();
    assert!(!help.contains("A note of the project"), "{help}");
}

#[test]
fn the_subagent_guide_ends_with_what_the_project_has() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let empty = setup.af(lead, &["skill", "show", "subagents"]).ok();
    assert!(empty.contains("no roles, notes or shared paths yet"), "{empty}");
    setup.owner("storage.set_role", json!({"workspace":project, "name":"dev", "connector":"codex", "rules":"Never push."}));
    setup.af(lead, &["note", "add", "The build needs fontconfig."]).ok();
    setup.af(lead, &["alias", "path", "spec", "docs/spec.md"]).ok();
    let guide = setup.af(lead, &["skill", "show", "subagents"]).ok();
    for part in ["# Akerflux subagents", "`dev`: codex. Rules: Never push.", "- The build needs", "`spec` (path)"] {
        assert!(guide.contains(part), "{part} is missing in {guide}");
    }
    let general = setup.af(lead, &["skill", "show"]).ok();
    assert!(!general.contains("fontconfig"), "only the subagent guide has it");
}

#[test]
fn only_the_user_allows_and_approves_the_folder_of_the_project() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    write(&project, "roles/dev.md", "---\nconnector: codex\n---\nFrom the repository.");
    let shared = setup.af(lead, &["shared"]).ok();
    assert!(shared.contains("has not allowed"), "{shared}");
    assert!(setup.af(lead, &["role"]).ok().is_empty());
    let allow = setup.af(lead, &["shared", "allow"]);
    assert_eq!(allow.code, Some(4), "Allow all does not cover it: {}", allow.err);

    setup.owner("storage.allow", json!({ "workspace": project }));
    let listed = setup.owner("storage.list", json!({ "workspace": project }));
    assert_eq!(listed["folder"]["files"][0]["review"], "new");
    let hash = listed["folder"]["files"][0]["hash"].as_str().unwrap().to_owned();
    assert!(setup.af(lead, &["role"]).ok().is_empty(), "not before the approval");
    let own = setup.af(lead, &["shared", "approve", "roles/dev.md", &hash]);
    assert_eq!(own.code, Some(4), "{}", own.err);
    let params = json!({ "workspace": project, "file": "roles/dev.md", "hash": hash });
    setup.owner("storage.approve", params);
    assert_eq!(setup.af(lead, &["role"]).ok(), "dev\tcodex\t.akerflux\n");
}

#[test]
fn a_shared_file_counts_only_with_the_text_that_was_approved() {
    let (_root, project, mut storage) = storage();
    storage.set_role(&project, &role("dev", "From the profile")).unwrap();
    write(&project, "roles/dev.md", "---\nconnector: opencode\n---\nFrom the project");
    write(&project, "notes.md", "# Notes\n\n- One\nTwo\n");
    write(&project, "docs/build.md", "How to build");
    write(&project, "skills/ship/SKILL.md", "---\nname: ship\ndescription: Ship it\n---\nSteps");
    assert!(storage.read(&project).files.is_empty(), "the user has not allowed the folder");

    storage.allow(&project, true).unwrap();
    let contents = storage.read(&project);
    assert_eq!(contents.files.len(), 4);
    assert!(contents.files.iter().all(|file| file.review == Review::New));
    assert_eq!(contents.role("dev").unwrap().rules, "From the profile");
    assert!(contents.notes.is_empty() && contents.docs.is_empty() && contents.skills.is_empty());

    for file in ["roles/dev.md", "notes.md", "docs/build.md", "skills/ship/SKILL.md"] {
        approve(&mut storage, &project, file);
    }
    let contents = storage.read(&project);
    let dev = contents.role("dev").unwrap();
    assert_eq!((dev.rules.as_str(), dev.origin), ("From the project", Origin::Project));
    assert_eq!(contents.notes.len(), 2);
    assert_eq!((contents.docs.len(), contents.skills[0].name.as_str()), (1, "ship"));

    let old = contents.files.iter().find(|file| file.file == "roles/dev.md").unwrap().hash.clone();
    write(&project, "roles/dev.md", "---\nconnector: opencode\n---\nSomething else");
    let contents = storage.read(&project);
    assert_eq!(contents.role("dev").unwrap().rules, "From the profile");
    let changed = contents.files.iter().find(|file| file.file == "roles/dev.md").unwrap();
    assert_eq!(changed.review, Review::Changed);
    let stale = storage.approve(&project, "roles/dev.md", &old).unwrap_err();
    assert!(stale.contains("changed"), "{stale}");

    storage.allow(&project, false).unwrap();
    assert!(storage.read(&project).skills.is_empty());
}

#[test]
fn unsafe_shared_files_are_never_used() {
    let (root, project, mut storage) = storage();
    storage.allow(&project, true).unwrap();
    let secret = root.path().join("secret.md");
    fs::write(&secret, "a secret").unwrap();
    write(&project, "docs/real.md", "text");
    std::os::unix::fs::symlink(&secret, project.join(".akerflux/docs/link.md")).unwrap();
    write(&project, "roles/access.md", "---\nconnector: codex\nallow_all: true\n---\n");
    write(&project, "roles/hidden.md", "---\nconnector: codex\n---\nPush\u{202e}Never");
    write(&project, "docs/big.md", &"x".repeat(65 * 1024));
    let files = storage.read(&project).files;
    assert!(files.iter().all(|file| file.file != "docs/link.md"), "links are not followed");
    for name in ["roles/access.md", "roles/hidden.md", "docs/big.md"] {
        let file = files.iter().find(|file| file.file == name).unwrap();
        assert_eq!(file.review, Review::Unusable, "{name}");
        assert!(storage.approve(&project, name, &file.hash).is_err(), "{name}");
    }

    let linked = root.path().join("linked");
    fs::create_dir(&linked).unwrap();
    std::os::unix::fs::symlink(project.join(".akerflux"), linked.join(".akerflux")).unwrap();
    storage.allow(&linked, true).unwrap();
    assert!(storage.read(&linked).files.is_empty(), "the folder itself is a link");
}

#[test]
fn the_profile_in_a_home_folder_is_not_a_shared_folder() {
    let root = scratch();
    let home = root.path().canonicalize().unwrap();
    let profile = home.join(".akerflux");
    let mut storage = ProjectStorage::open(&profile.join("p")).unwrap();
    storage.allow(&home, true).unwrap();
    fs::write(profile.join("notes.md"), "- Not a note").unwrap();
    assert!(storage.read(&home).files.is_empty());
}

#[test]
fn notes_and_roles_are_checked_before_they_are_saved() {
    let (_root, project, mut storage) = storage();
    for bad in ["", "two\nlines", "# heading", &"x".repeat(301)] {
        assert!(storage.add_note(&project, bad).is_err(), "{bad:?}");
    }
    storage.add_note(&project, "Run fmt first").unwrap();
    storage.add_note(&project, "Run clippy").unwrap();
    storage.add_note(&project, "Run clippy").unwrap();
    assert_eq!(storage.read(&project).notes.len(), 2);
    assert!(storage.remove_note(&project, "Run").is_err(), "two notes start like this");
    assert!(storage.remove_note(&project, "").is_err());
    assert_eq!(storage.remove_note(&project, "Run f").unwrap(), "Run fmt first");
    for bad in ["", "../dev", "Dev", "a/b"] {
        assert!(storage.set_role(&project, &role(bad, "")).is_err(), "{bad:?}");
        assert!(storage.remove_role(&project, bad).is_err(), "{bad:?}");
    }
    let mut broken = role("dev", "");
    broken.setups[0].connector = "codex\nmodel: other".into();
    assert!(storage.set_role(&project, &broken).is_err());
}

#[test]
fn the_user_edits_roles_and_notes_and_reviews_the_folder_in_the_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let root = scratch();
    let project = root.path().canonicalize().unwrap().join("project");
    fs::create_dir(&project).unwrap();
    let mut controller = Controller::production(None);
    let profile = Profile::new(root.path().join("profile"));
    controller.open_aliases(&profile, Path::new(env!("CARGO_BIN_EXE_akerflux")));
    let chat = controller.create_thread(akerflux::agents::AgentId::OpenCode, project.clone());
    controller.select(chat);
    let controller = Rc::new(RefCell::new(controller));
    let ui = AppWindow::new().unwrap();
    let configs = Rc::new(VecModel::default());
    ui.set_agent_configs(ModelRc::from(configs.clone()));
    let _bridge = AppBridge::attach(&ui, controller.clone(), configs);
    let model = ui.global::<ProjectSettingsModel>();
    let row = |index| model.get_items().row_data(index).unwrap();

    model.invoke_open_scope("agent".into());
    assert!(!model.get_folder_scope(), "one chat has no roles of its own");
    model.invoke_open_scope(project.to_str().unwrap().into());
    assert!(model.get_folder_scope());

    model.invoke_select_tab(4);
    model.invoke_edit("".into());
    model.set_name("dev".into());
    let setup = |connector: &str, model: &str| SetupRow { connector: connector.into(), model: model.into(), ..Default::default() };
    model.set_setups(ModelRc::new(VecModel::from(vec![setup("codex", "gpt-5"), setup("opencode", ""), setup("claude-code", "")])));
    model.invoke_move_setup(1, 0);
    model.invoke_remove_setup(2);
    model.set_content("Never push.".into());
    model.invoke_save();
    assert_eq!(model.get_error(), "");
    assert_eq!((row(0).name.as_str(), row(0).description.as_str()), ("dev", "opencode → codex, gpt-5 · Never push."));
    model.invoke_edit("dev".into());
    let labels = model.get_setups().iter().map(|row| row.label.to_string()).collect::<Vec<_>>();
    assert!(labels[0].ends_with(" · Default model") && labels[1].ends_with(" · gpt-5"), "{labels:?}");
    model.set_name("developer".into());
    model.invoke_save();
    assert_eq!(model.get_error(), "");
    assert_eq!((model.get_items().row_count(), row(0).name.as_str()), (1, "developer"));

    model.invoke_select_tab(5);
    model.invoke_edit("".into());
    model.set_content("Run fmt.".into());
    model.invoke_save();
    assert_eq!(row(0).name, "Run fmt.");
    model.invoke_remove("Run fmt.".into());
    assert_eq!(model.get_items().row_count(), 0);

    write(&project, "roles/developer.md", "---\nconnector: opencode\n---\nShared rules");
    model.invoke_select_tab(6);
    assert!(!model.get_shared_allowed() && model.get_items().row_count() == 0);
    model.invoke_allow_shared(true);
    assert!(model.get_shared_allowed() && row(0).description.starts_with("New."));
    model.invoke_edit("roles/developer.md".into());
    assert!(model.get_content().contains("Shared rules") && model.get_enabled());
    write(&project, "roles/developer.md", "---\nconnector: opencode\n---\nChanged meanwhile");
    model.invoke_save();
    assert!(model.get_error().contains("changed"), "{}", model.get_error());
    model.invoke_edit("roles/developer.md".into());
    model.invoke_save();
    assert_eq!(model.get_error(), "");
    assert_eq!(row(0).description, "In use");
    model.invoke_select_tab(4);
    assert!(!row(0).local, "a role of the project is changed in the project");
    let contents = controller.borrow().project_contents(&project);
    assert_eq!(contents.role("developer").unwrap().rules, "Changed meanwhile");
}
