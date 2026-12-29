//! Who works on an issue: roles, groups of roles, their conditions, and the
//! aliases for agents that became roles.

use crate::agent_tooling::Setup;
use crate::issues::Window;
use crate::support::scratch;
use akerflux::api::Profile;
use akerflux::app::Controller;
use akerflux::issues::{Executor, executors_text};
use akerflux::project_storage::{Group, ModelSetup, Origin, ProjectStorage, Review, Role};
use akerflux::ui::{ExecutorRow, IssuesModel, ProjectSettingsModel, SetupRow};
use serde_json::json;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::fs;
use std::path::Path;

const ROLES_TAB: i32 = 4;
const ISSUES_TAB: i32 = 8;

fn who(name: &str, when: Option<&str>) -> Executor {
    Executor { name: name.into(), when: when.map(Into::into) }
}

fn role(name: &str) -> Role {
    Role {
        name: name.into(),
        setups: vec![ModelSetup { connector: "codex".into(), model: Some("gpt-5".into()), effort: None }],
        rules: String::new(),
        origin: Origin::Profile,
    }
}

fn group(name: &str, roles: &[&str]) -> Group {
    Group {
        name: name.into(),
        roles: roles.iter().map(|role| (*role).into()).collect(),
        setups: Vec::new(),
        text: "The reviewer checks each commit.".into(),
        origin: Origin::Profile,
    }
}

#[test]
fn an_agent_keeps_who_works_on_a_category_and_starts_from_that() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    let child = setup.child(lead, "Developer");
    setup.owner("storage.set_role", json!({"workspace":project, "name":"developer", "connector":"codex", "model":"gpt-5", "effort":"high"}));
    setup.owner("storage.set_role", json!({"workspace":project, "name":"reviewer", "connector":"opencode"}));
    let made = setup.af(lead, &["group", "set", "pair", "developer", "reviewer", "The reviewer checks each commit."]);
    assert_eq!(made.ok(), "pair\tdeveloper, reviewer\tprofile\n");
    assert_eq!(setup.af(child, &["group"]).ok(), "pair\tdeveloper, reviewer\tprofile\n");
    assert!(setup.af(child, &["group", "pair"]).ok().ends_with("The reviewer checks each commit.\n"));
    for args in [
        &["group", "set", "duo", "developer", "nobody"][..],
        &["group", "set", "developer", "reviewer"],
        &["group", "set", "pair"],
        &["role", "set", "pair", "codex"],
        &["group", "duo"],
    ] {
        assert_ne!(setup.af(lead, args).code, Some(0), "{args:?}");
    }
    let guide = setup.af(lead, &["skill", "show", "subagents"]).ok();
    assert!(guide.contains("- `pair`: developer, reviewer. The reviewer checks"), "{guide}");

    setup.af(lead, &["issue", "new", "One", "--category", "Editor"]).ok();
    assert!(setup.af(lead, &["issue", "read", "1"]).ok().contains("Executors: not chosen"));
    assert!(setup.af(lead, &["issue", "who", "1"]).ok().contains("No executors are set"));
    let condition = "developer=Only texts or docs change";
    let set = setup.af(lead, &["issue", "who", "--category", "Editor", "pair", condition]).ok();
    assert_eq!(set, "Editor\tpair, or developer if “Only texts or docs change”\n");
    let shown = "From Editor\n\
        \x20 default\tpair\tThe reviewer checks each commit.\n\
        \x20   af new developer\tcodex, gpt-5, high\n\
        \x20   af new reviewer\topencode\n\
        \x20 if: Only texts or docs change\tdeveloper\n\
        \x20   af new developer\tcodex, gpt-5, high\n";
    assert_eq!(setup.af(child, &["issue", "who", "1"]).ok(), shown);
    assert!(setup.af(child, &["issue", "read", "1"]).ok().contains(shown));

    // An issue has its own list instead, never both.
    setup.af(lead, &["issue", "who", "1", "reviewer", "developer"]).ok();
    let own = setup.af(lead, &["issue", "who", "1"]).ok();
    assert!(own.starts_with("  default\treviewer\n") && own.contains("  otherwise\tdeveloper\n"), "{own}");
    assert!(!own.contains("pair"), "{own}");
    let new = ["issue", "new", "Two", "--category", "Editor", "--who", "developer", "--who", "pair=It is large"];
    setup.af(lead, &new).ok();
    let list = setup.controller.issues().read(&project, 2).unwrap().issue.executors;
    assert_eq!(list, [who("developer", None), who("pair", Some("It is large"))]);

    for args in [
        &["issue", "who", "1", "nobody"][..],
        &["issue", "who", "1", "developer="],
        &["issue", "who", "1", "pair", "--clear"],
        &["issue", "who", "9", "pair"],
        &["issue", "who"],
        &["issue", "new", "Three", "--who", "nobody"],
    ] {
        assert_ne!(setup.af(lead, args).code, Some(0), "{args:?}");
    }
    for args in [&["issue", "who", "1", "pair"][..], &["issue", "who", "1", "--clear"]] {
        assert_ne!(setup.af(child, args).code, Some(0), "a subagent only reads: {args:?}");
    }
    assert!(setup.controller.issues().read(&project, 3).is_err(), "nothing is left of a refused issue");

    // What is used stays.
    let used = setup.af(lead, &["role", "rm", "developer"]);
    assert_ne!(used.code, Some(0));
    assert!(used.err.contains("`developer` is in pair, the category Editor and 2 issues"), "{}", used.err);
    setup.af(lead, &["issue", "who", "1", "--clear"]).ok();
    assert!(setup.af(lead, &["issue", "who", "1"]).ok().starts_with("From Editor\n"));
    setup.af(lead, &["issue", "who", "2", "--clear"]).ok();
    setup.af(lead, &["issue", "who", "--category", "editor", "--clear"]).ok();
    assert_eq!(setup.af(lead, &["group", "rm", "pair"]).ok(), "pair\tremoved\n");
    setup.owner("storage.remove_role", json!({"workspace":project, "name":"developer"}));
}

#[test]
fn an_agent_asks_before_it_changes_executors_that_the_user_chose() {
    let mut setup = Setup::with_approvals(true);
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    for name in ["developer", "tester"] {
        setup.owner("storage.set_role", json!({"workspace":project, "name":name, "connector":"codex"}));
    }
    setup.af(lead, &["issue", "new", "One", "--category", "Editor"]).ok();
    setup.af(lead, &["issue", "new", "Two"]).ok();
    setup.af(lead, &["issue", "who", "1", "developer"]).ok();
    setup.af(lead, &["issue", "who", "--category", "Editor", "developer"]).ok();

    let list = json!([{ "name": "developer" }]);
    setup.owner("issues.set_executors", json!({ "workspace": project, "category": "Editor", "executors": list }));
    setup.owner("issues.set_executors", json!({ "workspace": project, "issue": 2, "executors": list }));
    assert!(setup.af(lead, &["issue", "who", "2"]).ok().contains("The user chose these executors"));
    for args in [
        &["issue", "who", "--category", "editor", "tester"][..],
        &["issue", "who", "2", "tester"],
        // This would replace the choice of the user for the category.
        &["issue", "who", "1", "tester"],
        &["issue", "new", "Three", "--category", "Editor", "--who", "tester"],
    ] {
        assert_eq!(setup.af(lead, args).code, Some(4), "{args:?}");
    }
    setup.af(lead, &["issue", "new", "Three", "--category", "Editor"]).ok();

    let pending = setup.owner("permissions.pending", json!({}));
    let requests = pending["requests"].as_array().unwrap();
    let request = requests.iter().find(|request| {
        request["reason"].as_str().is_some_and(|reason| reason.contains("executors of issue 2: tester"))
    });
    let request = request.unwrap_or_else(|| panic!("{pending}"));
    let decision = json!({ "request_id": request["id"], "scope": request["scope"] });
    setup.owner("permissions.approve", decision);
    assert_eq!(setup.af(lead, &["issue", "who", "2", "developer", "tester"]).code, Some(4), "another list");
    assert_eq!(setup.af(lead, &["issue", "who", "2", "tester"]).ok(), "2\ttester\n");
}

#[test]
fn a_group_of_the_project_folder_counts_after_the_approval() {
    let root = scratch();
    let project = root.path().join("project");
    fs::create_dir_all(project.join(".akerflux/groups")).unwrap();
    let mut storage = ProjectStorage::open(&root.path().join("profile/p")).unwrap();
    let error = storage.set_group(&project, &group("pair", &["dev", "reviewer"])).unwrap_err();
    assert!(error.contains("There is no role `dev`"), "{error}");
    storage.set_role(&project, &role("dev")).unwrap();
    storage.set_group(&project, &group("pair", &["dev", "dev"])).unwrap();
    let file = root.path().join("profile/p/project/groups/pair.md");
    let content = "---\nroles: dev, dev\n---\nThe reviewer checks each commit.\n";
    assert_eq!(fs::read_to_string(file).unwrap(), content);
    for bad in [&[][..], &["../dev"], &["dev"; 11]] {
        assert!(storage.set_group(&project, &group("pair", bad)).is_err(), "{bad:?}");
    }

    storage.allow(&project, true).unwrap();
    fs::write(project.join(".akerflux/groups/pair.md"), "---\nroles: [dev, tester]\n---\nShared").unwrap();
    fs::write(project.join(".akerflux/groups/bad.md"), "---\nroles: dev\nconnector: codex\n---\n").unwrap();
    let contents = storage.read(&project);
    assert_eq!(contents.group("pair").unwrap().origin, Origin::Profile);
    let review = |file: &str| contents.files.iter().find(|found| found.file == file).unwrap();
    assert_eq!(review("groups/bad.md").review, Review::Unusable);
    storage.approve(&project, "groups/pair.md", &review("groups/pair.md").hash).unwrap();
    let contents = storage.read(&project);
    let members = contents.members("pair").unwrap();
    assert_eq!((members[0].0, members[0].1.is_some()), ("dev", true));
    assert_eq!((members[1].0, members[1].1.is_some()), ("tester", false), "a missing role is shown");
    assert!(contents.members("nobody").is_none());
}

#[test]
fn aliases_for_agents_become_roles_at_the_start_and_nothing_is_lost() {
    let root = scratch();
    let project = root.path().canonicalize().unwrap().join("project");
    fs::create_dir(&project).unwrap();
    let profile = Profile::new(root.path().join("profile"));
    let folder = profile.projects_dir().join("project");
    let mut storage = ProjectStorage::open(&profile.projects_dir()).unwrap();
    storage.set_role(&project, &role("taken")).unwrap();
    let agent = |name: &str, effort: &str, audience: serde_json::Value, owner: u64, at: u64| {
        json!({
            "name": name, "audience": audience, "owner": owner, "project": project, "set_at": at,
            "value": { "kind": "agent", "connector": "codex", "model": "gpt-5", "effort": effort }
        })
    };
    let command = json!({
        "name": "test", "audience": "project", "owner": 1, "project": project, "set_at": 1,
        "value": { "kind": "command", "command": "cargo test" }
    });
    let aliases = json!([
        agent("dev", "low", json!("children"), 2, 9),
        agent("dev", "high", json!("project"), 1, 5),
        agent("dev", "low", json!("children"), 3, 3),
        agent("v1.fast", "low", json!("project"), 1, 5),
        agent("taken", "low", json!("project"), 1, 5),
        command
    ]);
    fs::write(folder.join("aliases.json"), aliases.to_string()).unwrap();

    for start in ["first", "second"] {
        let mut controller = Controller::production(None);
        controller.open_aliases(&profile, Path::new(env!("CARGO_BIN_EXE_akerflux")));
        let contents = controller.project_contents(&project);
        let roles = contents.roles.iter().map(|role| format!("{}: {}", role.name, role.setup()));
        assert_eq!(
            roles.collect::<Vec<_>>(),
            [
                "dev: codex, gpt-5, high",
                "dev-2: codex, gpt-5, low",
                "taken: codex, gpt-5",
                "v1-fast: codex, gpt-5, low"
            ],
            "{start} start"
        );
        let left = controller.aliases().in_project(&project);
        assert_eq!(left.iter().map(|alias| alias.name.as_str()).collect::<Vec<_>>(), ["test"]);
    }
    assert!(!fs::read_to_string(folder.join("aliases.json")).unwrap().contains("agent"));
}

fn names(model: &IssuesModel<'_>) -> Vec<String> {
    model.get_executors().iter().map(|row| row.name.to_string()).collect()
}

/// A window with an issue in the category Parser, two roles and a group.
pub(crate) fn window() -> Window {
    let window = Window::new();
    window.issue("The text", None);
    {
        let mut controller = window.controller.borrow_mut();
        let storage = controller.project_storage();
        storage.set_role(&window.project, &role("developer")).unwrap();
        storage.set_role(&window.project, &role("reviewer")).unwrap();
        storage.set_group(&window.project, &group("pair", &["developer", "reviewer"])).unwrap();
        let list = vec![who("pair", None), who("developer", Some("only docs"))];
        controller
            .change_issues(|store| store.set_category_executors(&window.project, "Parser", list, false))
            .unwrap();
    }
    window.bridge.refresh(&window.ui);
    window
}

#[test]
fn the_user_chooses_executors_in_the_dialog_of_an_issue() {
    let window = window();
    let model = window.model();
    let press = |label: &str| {
        window.element(label).unwrap_or_else(|| panic!("no {label}")).invoke_accessible_default_action();
    };
    let own = || window.saved(1).issue.executors;
    model.invoke_open_issue(1);
    assert_eq!(model.get_setups().iter().collect::<Vec<_>>(), ["pair", "developer", "reviewer"]);
    assert_eq!(model.get_setup_kinds().iter().collect::<Vec<_>>(), ["Groups", "Roles", "Roles"]);
    assert_eq!(model.get_inherited(), "pair, or developer if “only docs”");
    assert!(!model.get_own_executors() && names(&model).is_empty());
    // Another category has nobody, and typing the first one brings them back.
    model.set_category("Printer".into());
    model.invoke_category_edited();
    assert_eq!(model.get_inherited(), "");
    model.set_category("parser".into());
    model.invoke_category_edited();
    assert_eq!(model.get_inherited_from(), "Parser");
    model.set_category("Parser".into());

    press("Change for this issue");
    assert_eq!(names(&model), ["pair", "developer"]);
    let row = |index| model.get_executors().row_data(index).unwrap();
    assert_eq!(row(0).detail, "developer: codex, gpt-5 · reviewer: codex, gpt-5");
    assert_eq!(row(1).detail, "codex, gpt-5");
    press("Move executor 2 up");
    press("Add an executor");
    model.invoke_save();
    assert!(model.get_problem().contains("Choose a role or group"), "{}", model.get_problem());
    model.invoke_choose_executor(2, 2);
    model.get_executors().set_row_data(2, ExecutorRow { condition: "it is ".into(), ..row(2) });
    // A new role while the user types changes neither the names nor the text.
    window.controller.borrow_mut().project_storage().set_role(&window.project, &role("alpha")).unwrap();
    window.until("the menu to follow", || model.get_setups().row_count() == 4);
    assert_eq!(names(&model), ["developer", "pair", "reviewer"]);
    assert_eq!(row(2).condition, "it is ");
    model.invoke_close(false);
    assert_eq!(model.get_question(), "discard");
    model.set_question("".into());
    model.invoke_save();
    assert_eq!(model.get_problem(), "");
    let saved = vec![who("developer", Some("only docs")), who("pair", None), who("reviewer", Some("it is"))];
    assert_eq!(own(), saved);
    assert!(window.controller.borrow().issues().user_chose_executors(&window.project, Some(1), None));

    // An agent changes them, or a role goes away, while the dialog is open.
    model.invoke_open_issue(1);
    assert!(model.get_own_executors());
    let change = akerflux::issues::Change { executors: Some(vec![who("alpha", None)]), ..Default::default() };
    let project = window.project.clone();
    window.controller.borrow_mut().change_issues(|store| store.change(&project, 1, &change, None)).unwrap();
    window.bridge.refresh(&window.ui);
    assert_eq!(names(&model), ["alpha"]);
    window.controller.borrow_mut().project_storage().remove_role(&project, "alpha").unwrap();
    window.until("the missing role", || row(0).missing);
    assert_eq!(row(0).detail, "There is no role or group with this name.");
    model.set_title("Another title".into());
    model.invoke_save();
    assert_eq!(model.get_problem(), "", "a missing name does not block other changes");
    assert_eq!(own(), [who("alpha", None)]);

    model.invoke_open_issue(1);
    press("Use the list of Parser");
    assert!(!model.get_own_executors());
    model.invoke_save();
    assert!(own().is_empty());
}

#[test]
fn a_project_without_roles_leads_to_the_settings_first() {
    let window = Window::new();
    window.issue("The text", None);
    let model = window.model();
    let settings = window.ui.global::<ProjectSettingsModel>();
    model.invoke_open_issue(1);
    window.element("Add an executor").unwrap().invoke_accessible_default_action();
    assert!(settings.get_open() && settings.get_tab() == ROLES_TAB);
    assert!(model.get_open() && names(&model).is_empty(), "the issue stays open below");
}

#[test]
fn groups_and_executors_by_category_are_edited_in_the_project_settings() {
    let window = window();
    let model = window.model();
    let settings = window.ui.global::<ProjectSettingsModel>();
    settings.invoke_open_scope(window.project.to_str().unwrap().into());
    settings.invoke_select_tab(ROLES_TAB);
    let groups = || settings.get_role_groups();
    assert_eq!(groups().row_data(0).unwrap().description, "developer, reviewer · The reviewer checks each commit.");
    settings.invoke_add_group();
    settings.set_name("twins".into());
    settings.set_members("developer, nobody".into());
    settings.invoke_save();
    assert!(settings.get_error().contains("no role `nobody`"), "{}", settings.get_error());
    settings.set_members("developer, developer".into());
    settings.invoke_save();
    assert_eq!(settings.get_error(), "");
    assert_eq!(groups().row_count(), 2);

    // A new name goes everywhere.
    settings.invoke_edit("developer".into());
    assert!(!settings.get_group_editor());
    settings.set_name("dev".into());
    settings.invoke_save();
    assert_eq!(settings.get_error(), "");
    assert_eq!(groups().row_data(1).unwrap().description, "dev, dev");
    settings.invoke_edit("pair".into());
    assert_eq!((settings.get_group_editor(), settings.get_members().as_str()), (true, "dev, reviewer"));
    assert_eq!(settings.get_setups_note(), "dev, reviewer have models of their own.");
    settings.set_setups(ModelRc::new(VecModel::from(vec![SetupRow { connector: "opencode".into(), ..Default::default() }])));
    settings.set_name("duo".into());
    settings.invoke_save();
    assert_eq!(settings.get_error(), "");
    let text = || {
        let board = window.controller.borrow().issues().board(&window.project).unwrap();
        executors_text(board.executors_of("Parser").unwrap().1)
    };
    assert_eq!(text(), "duo, or dev if “only docs”");
    let duo = window.controller.borrow().project_contents(&window.project).group("duo").unwrap().setups.clone();
    assert_eq!(duo, [ModelSetup { connector: "opencode".into(), model: None, effort: None }], "the group keeps its models");
    let by_user = window.controller.borrow().project_contents(&window.project).by_user;
    assert_eq!(by_user.into_iter().collect::<Vec<_>>(), ["dev", "duo", "twins"]);

    settings.invoke_ask_remove("dev".into());
    assert_eq!(settings.get_delete_text(), "dev is in duo, twins and the category Parser. Delete it?");
    settings.set_delete_id("".into());
    settings.invoke_ask_remove("twins".into());
    assert_eq!(settings.get_delete_text(), "Delete twins?");
    settings.invoke_remove("twins".into());
    assert_eq!((settings.get_error().as_str(), groups().row_count()), ("", 1));

    settings.invoke_select_tab(ISSUES_TAB);
    assert!(!model.get_executors_open());
    model.set_executors_open(true);
    let rows = || model.get_category_executors().row_data(0).unwrap().rows;
    assert_eq!((model.get_category_executors().row_count(), rows().row_count()), (1, 2));
    assert!(window.element("Remove executor 1 for Parser").is_some());
    model.invoke_category_action("remove".into(), 0, 1);
    model.invoke_category_action("add".into(), 0, 0);
    model.invoke_choose_category_executor(0, 1, 2);
    assert!(model.get_executors_edited());
    assert_eq!(text(), "duo, or dev if “only docs”", "not before Save");
    model.invoke_category_action("save".into(), 0, 0);
    assert_eq!(settings.get_error(), "");
    assert_eq!(text(), "duo, or reviewer");
    let controller = window.controller.borrow();
    assert!(controller.issues().user_chose_executors(&window.project, None, Some("Parser")));
}
