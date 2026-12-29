//! The model catalog and the models of roles and groups, as an agent uses
//! them through `af`.

use crate::agent_tooling::Setup;
use akerflux::store::AgentSetting;
use serde_json::Value;
use std::fs;

/// Points a connector at the fixture of the setup with these arguments.
fn connector(setup: &mut Setup, id: &str, args: &str, enabled: bool) {
    let adapter = setup.root.path().canonicalize().unwrap().join("adapter.sh");
    setup.controller.upsert_agent_setting(AgentSetting {
        id: id.into(),
        enabled,
        command: adapter.display().to_string(),
        args: args.into(),
        ..Default::default()
    });
}

fn saved_catalog(setup: &Setup) -> String {
    let files = [setup.profile.join("models.json"), setup.profile.join("local/models.json")];
    files.iter().find_map(|file| fs::read_to_string(file).ok()).unwrap_or_default()
}

#[test]
fn the_catalog_lists_models_and_a_refresh_replaces_the_list_unless_it_fails() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let parent = setup.chat(&project);

    let models = setup.af(parent, &["models", "codex", "gpt-5"]).ok();
    let mut lines = models.lines();
    assert_eq!(lines.next(), Some("codex\tCodex\t3 models\tupdated just now"), "{models}");
    assert_eq!(lines.next(), Some("gpt-5\tGPT-5\teffort minimal low* high\tverbosity quiet normal* detailed"));
    assert_eq!(lines.next(), None, "{models}");
    assert_eq!(setup.af(parent, &["ls"]).ok(), "", "no subagent reads the list");
    let all = setup.af(parent, &["models", "codex"]).ok();
    assert!(all.contains("claude-haiku\tClaude Haiku\teffort low* medium high max"), "{all}");

    // Antigravity is read with its `models` command, without a session.
    let marker = setup.root.path().join("antigravity.calls");
    let args = |models: &str| format!("--marker-file '{}' {models} acp --mode subagent-child", marker.display());
    connector(&mut setup, "antigravity", &args(""), true);
    let listed = setup.af(parent, &["models", "antigravity"]).ok();
    assert!(listed.contains("fixture-pro\tFixture Pro\teffort low high\n"), "{listed}");
    assert!(listed.contains("fixture-flash\tFixture Flash\n"), "{listed}");
    let calls = fs::read_to_string(&marker).unwrap();
    assert!(calls.contains("models") && !calls.contains("session/new"), "{calls}");

    // A model that is gone leaves the catalog.
    connector(&mut setup, "antigravity", &args("--models short"), true);
    let refreshed = setup.af(parent, &["models", "refresh", "antigravity"]).ok();
    assert_eq!(refreshed, "antigravity\trefreshing\nantigravity\t1 model\tupdated just now\n");
    let listed = setup.af(parent, &["models", "antigravity"]).ok();
    assert!(!listed.contains("fixture-pro") && listed.contains("fixture-flash"), "{listed}");

    // A refresh that fails proves nothing: the last list stays with its age.
    connector(&mut setup, "antigravity", &args("--models none"), true);
    let failed = setup.af(parent, &["models", "refresh", "antigravity"]).ok();
    assert!(failed.ends_with("refresh failed just now: `models` listed no models. Check the Google sign-in. List from just now\n"), "{failed}");
    let listed = setup.af(parent, &["models", "antigravity"]).ok();
    assert!(listed.contains("fixture-flash"), "{listed}");

    // A connector that is disabled leaves the catalog, also the saved one.
    assert!(saved_catalog(&setup).contains("\"codex\""));
    connector(&mut setup, "codex", "--mode subagent-child", false);
    let summary = setup.af(parent, &["models"]).ok();
    assert!(!summary.contains("codex") && summary.contains("opencode"), "{summary}");
    assert!(!saved_catalog(&setup).contains("\"codex\""), "{}", saved_catalog(&setup));

    // A provider is read with its connector and reported alone.
    connector(&mut setup, "opencode", "--mode legacy-model --models providers", true);
    let refreshed = setup.af(parent, &["models", "refresh", "opencode/other"]).ok();
    assert_eq!(refreshed, "opencode/other\trefreshing\nopencode/other\t1 model, 1 provider\tupdated just now\n");
    let missing = setup.af(parent, &["models", "refresh", "opencode/none"]);
    assert_ne!(missing.code, Some(0), "{}", missing.out);
    assert!(missing.err.contains("has no provider `none`. Providers: fixture, other."), "{}", missing.err);

    let json = setup.af(parent, &["--json", "models", "opencode", "WORD-THAT-MATCHES-NOTHING"]).ok();
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["connectors"][0]["models"], serde_json::json!([]));
}

#[test]
fn a_role_takes_its_first_available_model_and_says_what_it_skipped() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    // The plan of Codex is used up, Claude Code needs a sign-in, Antigravity
    // lists a model that its sessions do not offer, and OpenCode does not
    // report limits.
    connector(&mut setup, "codex", "--quota now --mode subagent-child", true);
    connector(&mut setup, "claude-code", "--mode new-fail", true);
    connector(&mut setup, "antigravity", "acp --mode subagent-child", true);
    setup.af(lead, &["models", "refresh"]).ok();

    let entries = [
        "codex, gpt-5, high",
        "codex, gpt-5, ultra",
        "claude-code, claude-sonnet",
        "antigravity, fixture-pro",
        "opencode, claude-haiku, high",
    ];
    let mut set = vec!["role", "set", "dev"];
    for entry in entries {
        set.extend(["--setup", entry]);
    }
    set.push("Never push.");
    assert_eq!(setup.af(lead, &set).code, Some(4));
    setup.approve_model_edit(lead, false);
    let line = setup.af(lead, &set).ok();
    assert_eq!(line, format!("dev\t{}\tprofile\n", entries.join(" → ")));

    let shown = setup.af(lead, &["models", "dev"]).ok();
    let lines = shown.lines().collect::<Vec<_>>();
    assert_eq!(lines[0], "dev\trole\t5 models", "{shown}");
    assert!(lines[1].starts_with("1\tcodex, gpt-5, high\tusage limit reached (Weekly limit)"), "{shown}");
    assert_eq!(lines[2], "2\tcodex, gpt-5, ultra\tgpt-5 has no effort ultra, only minimal, low, high");
    assert_eq!(lines[3], "3\tclaude-code, claude-sonnet\tClaude Code needs a sign-in");
    assert_eq!(lines[4], "4\tantigravity, fixture-pro\tavailable", "the catalog cannot know: {shown}");
    assert_eq!(lines[5], "5\topencode, claude-haiku, high\tavailable");

    let made = setup.af(lead, &["new", "dev", "Parser", "Fix the parser"]).ok();
    let fields = made.lines().next().unwrap().split('\t').collect::<Vec<_>>();
    assert_eq!(fields[1..], ["started", "opencode", "claude-haiku", "high", "Parser"], "{made}");
    let took = made.lines().find(|line| line.starts_with("Took model")).unwrap_or_default();
    assert!(took.starts_with("Took model 5 of the role dev. Skipped 1, codex, gpt-5, high: usage limit reached"), "{made}");
    assert!(took.contains("; 3, claude-code, claude-sonnet: Claude Code needs a sign-in; "), "{made}");
    assert!(took.contains("; 4, antigravity, fixture-pro: The subagent did not start"), "{made}");
    let listed = setup.af(lead, &["ls"]).ok();
    assert_eq!(listed.lines().count(), 1, "a failed start leaves no subagent: {listed}");
    let child = fields[0].parse::<u64>().unwrap();
    setup.af(lead, &["wait", fields[0]]).ok();
    assert!(setup.prompts(child)[0].contains("Never push."), "the role still gives its rules");

    // A model of its own turns the list off and keeps the first connector.
    let own = setup.af(lead, &["new", "dev", "Own", "--model", "claude-sonnet"]).ok();
    assert!(own.lines().next().unwrap().contains("\tcodex\tclaude-sonnet\t"), "{own}");
    assert!(!own.contains("Took model"), "{own}");
}

#[test]
fn a_role_without_models_takes_its_group_and_without_a_group_the_user_decides() {
    let mut setup = Setup::new();
    let project = setup.project.clone();
    let lead = setup.chat(&project);
    setup.af(lead, &["role", "set", "tester", "--no-models", "Write the failing test first."]).ok();
    assert_eq!(setup.af(lead, &["role", "tester"]).ok(), "tester\tmodels of its group\tprofile\nWrite the failing test first.\n");

    let refused = setup.af(lead, &["new", "tester", "Tests"]);
    assert_ne!(refused.code, Some(0));
    let ask = "The role tester has no models, and no group gives it any. \
               Ask the user in one line to fill in which models the roles and groups should use. \
               Include [Set up roles](akerflux-settings:roles). \
               Do not choose or save models yourself. Continue after the user fills them in.";
    assert!(refused.err.contains(ask), "{}", refused.err);
    assert_eq!(setup.af(lead, &["ls"]).ok(), "");

    let group = ["group", "set", "pair", "tester", "--setup", "opencode, claude-sonnet", "--setup", "codex, gpt-5"];
    assert_eq!(setup.af(lead, &group).code, Some(4));
    setup.approve_model_edit(lead, false);
    let line = setup.af(lead, &group).ok();
    assert_eq!(line, "pair\ttester\tmodels opencode, claude-sonnet → codex, gpt-5\tprofile\n");
    let made = setup.af(lead, &["new", "tester", "Tests", "Cover the parser"]).ok();
    let fields = made.lines().next().unwrap().split('\t').collect::<Vec<_>>();
    assert_eq!(fields[2..4], ["opencode", "claude-sonnet"], "{made}");
    assert!(made.contains("Took model 1 of the group pair."), "{made}");
    let shown = setup.af(lead, &["models", "tester"]).ok();
    assert!(shown.starts_with("tester\trole\t2 models\tmodels of the group pair\n"), "{shown}");

    let unknown = setup.af(lead, &["new", "codex", "Tests", "--group", "pair"]);
    assert_eq!(unknown.code, Some(2), "--group goes with a role: {}", unknown.err);
}
