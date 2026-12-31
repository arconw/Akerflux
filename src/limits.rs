//! Usage limits of the account behind a connector, as the connector's own
//! adapter or command reports them. Akerflux reads no credentials and calls no
//! provider for this, and account names and plan descriptions are dropped.

use crate::acp::{self, Launch};
use crate::agents::{self, AgentId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Deadline for each request to the adapter, and for the command of
/// Antigravity.
const TIMEOUT: Duration = Duration::from_secs(20);
/// An answer is repeated for this long, so an agent that asks in a loop does
/// not start an adapter each time.
const KEEP: Duration = Duration::from_secs(60);
const METHOD_NOT_FOUND: i32 = -32601;
const MAX_NAME: usize = 80;

/// One measured limit. Every value is optional, because each connector reports
/// a different part.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Limit {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// ISO 8601 duration, such as `PT5H`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// `ok`, `warning` or `exceeded`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl Limit {
    pub(crate) fn percentage_used(&self) -> Option<f64> {
        self.used_percent.filter(|used| used.is_finite() && *used >= 0.0).or_else(|| {
            let limit = self.limit.filter(|limit| *limit > 0.0)?;
            let used = self.used.or_else(|| self.remaining.map(|left| limit - left))?;
            let percent = 100.0 * used / limit;
            (percent.is_finite() && percent >= 0.0).then_some(percent)
        })
    }

    /// What is used and left, in words, such as `62% used`.
    pub(crate) fn amounts(&self) -> Vec<String> {
        let unit = self.unit.as_ref().map(|unit| format!(" {unit}")).unwrap_or_default();
        let mut parts = Vec::new();
        parts.extend(self.used_percent.map(|percent| format!("{percent}% used")));
        match (self.used, self.limit) {
            (Some(used), Some(limit)) => parts.push(format!("{used} of {limit}{unit} used")),
            (Some(used), None) => parts.push(format!("{used}{unit} used")),
            (None, Some(limit)) => parts.push(format!("limit {limit}{unit}")),
            (None, None) => {}
        }
        parts.extend(self.remaining.map(|remaining| format!("{remaining}{unit} left")));
        parts
    }

    /// Time until the limit starts again, such as `resets in 2h 10m`.
    pub(crate) fn resets_in(&self, now: DateTime<Utc>) -> Option<String> {
        let at = DateTime::parse_from_rfc3339(self.resets_at.as_deref()?).ok()?;
        Some(format!("resets in {}", span((at.to_utc() - now).num_minutes())))
    }
}

/// Minutes as `48m`, `2h 10m` or `4d 6h`.
pub(crate) fn span(minutes: i64) -> String {
    let minutes = minutes.max(0);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    }
}

/// Limits that share one allowance, for example those of a model group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pool {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `available`, `exhausted`, `unavailable` or `no credits`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub limits: Vec<Limit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Reading {
    Reported { read_at: String, pools: Vec<Pool> },
    /// The connector works but has no limits to report.
    NotReported { message: String },
    Failed { message: String },
}

impl Reading {
    pub(crate) fn has_measurable_limits(&self) -> bool {
        matches!(self, Self::Reported { pools, .. } if pools.iter().any(|pool| {
            pool.limits.iter().any(|limit| limit.percentage_used().is_some())
        }))
    }

    fn not_reported(message: &str) -> Self {
        Self::NotReported {
            message: message.into(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
        }
    }

    fn reported(pools: Vec<Pool>) -> Self {
        if pools.is_empty() {
            return Self::not_reported("does not report usage limits for this account");
        }
        Self::Reported {
            read_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            pools,
        }
    }
}

/// Words that say what kind of limit it is, not whose.
const GENERIC_WORDS: [&str; 32] = [
    "limit", "limits", "weekly", "week", "hour", "hours", "five", "daily", "day", "plan", "usage",
    "models", "model", "remaining", "extra", "credits", "credit", "pool", "total", "all", "and",
    "the", "for", "per", "session", "monthly", "month", "requests", "tokens", "spend", "cost", "rate",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.len() >= 3 && !word.chars().all(|character| character.is_ascii_digit()))
        .filter(|word| !GENERIC_WORDS.contains(word))
        .map(ToOwned::to_owned)
        .collect()
}

/// Pools with the paid allowance beside the plan: the credits of Codex and the
/// extra usage of Claude Code. A plan with room works without them, and an
/// account that bought none reports them as exhausted, so they block no model.
const PAID_EXTRA_POOLS: [&str; 2] = ["credits", "extra_usage"];

impl Limit {
    fn reached(&self) -> bool {
        self.status.as_deref() == Some("exceeded") || self.used_percent.is_some_and(|used| used >= 100.0)
    }
}

impl Reading {
    /// Why `model` cannot start now, when the connector reports a reached
    /// limit for it. A limit or pool whose name shares a word with some of the
    /// connector's models, such as "Gemini Models" or "Weekly Opus limit",
    /// counts only for those; one that shares none counts for every model.
    /// `model` and each entry of `family` are IDs and names of models. Words
    /// of `owner`, the connector's name, name no model: "Claude Code" is the
    /// whole plan of that connector.
    #[must_use]
    pub fn reached_for(&self, model: &str, family: &[String], owner: &str, now: DateTime<Utc>) -> Option<String> {
        let Self::Reported { pools, .. } = self else { return None };
        let model = words(model);
        let owner = words(owner);
        let family = family
            .iter()
            .flat_map(|text| words(text))
            .filter(|word| !owner.contains(word))
            .collect::<std::collections::HashSet<_>>();
        let applies = |names: &[Option<&str>]| {
            let scope = names.iter().flatten().flat_map(|name| words(name)).filter(|word| family.contains(word)).collect::<Vec<_>>();
            scope.is_empty() || scope.iter().any(|word| model.contains(word))
        };
        for pool in pools.iter().filter(|pool| !PAID_EXTRA_POOLS.contains(&pool.id.as_str())) {
            let pool_names = [Some(pool.id.as_str()), pool.name.as_deref()];
            if pool.state.as_deref() == Some("exhausted") && applies(&pool_names) {
                let reset = pool.limits.iter().filter_map(|limit| limit.resets_in(now)).last();
                let name = pool.name.as_deref().unwrap_or(&pool.id);
                return Some(match reset {
                    Some(reset) => format!("usage limit reached ({name}), {reset}"),
                    None => format!("usage limit reached ({name})"),
                });
            }
            for limit in pool.limits.iter().filter(|limit| limit.reached()) {
                let names = [pool_names[0], pool_names[1], Some(limit.id.as_str()), limit.name.as_deref()];
                if applies(&names) {
                    let name = limit.name.as_deref().or(pool.name.as_deref()).unwrap_or(&limit.id);
                    return Some(match limit.resets_in(now) {
                        Some(reset) => format!("usage limit reached ({name}), {reset}"),
                        None => format!("usage limit reached ({name})"),
                    });
                }
            }
        }
        None
    }
}

/// Recent readings, valid only for the launch settings they were made with.
#[derive(Default)]
pub struct Cache(Mutex<HashMap<AgentId, (Launch, std::path::PathBuf, Instant, Reading)>>);

impl Cache {
    /// Blocks until the connector answers. Call it from a worker thread.
    pub fn read(&self, agent: AgentId, launch: Launch, workspace: &Path) -> Reading {
        let entries = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((known, folder, at, reading)) = entries().get(&agent)
            && *known == launch
            && folder == workspace
            && at.elapsed() < KEEP
        {
            return reading.clone();
        }
        self.read_again(agent, launch, workspace)
    }

    /// Like `read`, but asks the connector even when an answer is recent.
    pub fn read_again(&self, agent: AgentId, launch: Launch, workspace: &Path) -> Reading {
        let entries = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let reading = read(agent, launch.clone(), workspace);
        if !matches!(reading, Reading::Failed { .. }) {
            entries().insert(agent, (launch, workspace.to_owned(), Instant::now(), reading.clone()));
        }
        reading
    }
}

/// Starts the connector for a moment and asks for its limits. No prompt is
/// sent. `workspace` is the folder of a chat that uses the connector, so its
/// settings apply here too.
fn read(agent: AgentId, launch: Launch, workspace: &Path) -> Reading {
    let template = agent.builtin_template();
    if template == Some(AgentId::Antigravity)
        && let Some(position) = launch.args.iter().position(|arg| arg == "acp")
    {
        return read_antigravity(&launch, position);
    }
    let result = acp::Connection::spawn(launch.current_dir(workspace)).and_then(|connection| {
        let result = read_acp(&connection, template, workspace);
        let _ = connection.shutdown();
        result
    });
    match result {
        Ok(status) => Reading::reported(acp_pools(&status)),
        Err(acp::Error::Rpc { error, .. }) if error.code == METHOD_NOT_FOUND => {
            Reading::not_reported("does not report usage limits")
        }
        Err(acp::Error::Rpc { error, .. }) if error.code == agents::AUTH_REQUIRED => {
            Reading::failed("Sign-in required.")
        }
        Err(error) => Reading::failed(error.to_string()),
    }
}

fn read_acp(
    connection: &acp::Connection,
    template: Option<AgentId>,
    workspace: &Path,
) -> acp::Result<Value> {
    connection.initialize(TIMEOUT)?;
    let status = connection.quota_status(TIMEOUT)?;
    // Claude Code reads the account through a running session. One without a
    // message costs nothing and leaves no transcript.
    if template == Some(AgentId::ClaudeCode) && acp_pools(&status).is_empty() {
        connection.new_session(workspace, TIMEOUT)?;
        return connection.quota_status(TIMEOUT);
    }
    Ok(status)
}

/// `agy acp` has no request for limits, but the same program has a command for
/// scripts. `position` is the place of `acp` in the launch arguments.
fn read_antigravity(launch: &Launch, position: usize) -> Reading {
    if agents::gemini_key(launch) {
        return Reading::not_reported("does not report usage limits with an API key");
    }
    let mut command = std::process::Command::new(&launch.command);
    command
        .args(&launch.args[..position])
        .args(["usage", "--json"])
        .env_remove("AKERFLUX_GRANT")
        .envs(launch.env.iter().map(|(key, value)| (key, value)));
    agents::output_with_timeout(&mut command, TIMEOUT)
        .and_then(|output| serde_json::from_slice::<Value>(&output).ok())
        .and_then(|report| antigravity_pools(&report))
        .map_or_else(
            || Reading::failed("`usage --json` gave no answer. Check the Google sign-in."),
            Reading::reported,
        )
}

fn text(value: &Value, key: &str) -> Option<String> {
    let words = value.get(key)?.as_str()?.split_whitespace().collect::<Vec<_>>();
    let clean = words.join(" ").chars().filter(|c| !c.is_control()).take(MAX_NAME).collect::<String>();
    (!clean.is_empty()).then_some(clean)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key)?.as_f64()
}

fn percent(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    value.get(key).and_then(Value::as_array).into_iter().flatten()
}

/// Decodes the unstable ACP `quota/status` result. Entries without an ID are
/// skipped, as the protocol asks.
fn acp_pools(status: &Value) -> Vec<Pool> {
    let limit = |meter: &Value| {
        Some(Limit {
            id: text(meter, "meterId")?,
            name: text(meter, "label"),
            used_percent: number(meter, "usedPercent").map(percent),
            used: number(meter, "used"),
            limit: number(meter, "limit"),
            remaining: number(meter, "remaining"),
            unit: text(meter, "unit"),
            window: text(meter, "window"),
            resets_at: text(meter, "resetsAt"),
            status: text(meter, "status"),
        })
    };
    items(status, "pools")
        .filter_map(|pool| {
            Some(mark_empty_balance(Pool {
                id: text(pool, "poolId")?,
                name: text(pool, "label"),
                state: text(pool, "state"),
                limits: items(pool, "meters").filter_map(limit).collect(),
            }))
        })
        .collect()
}

/// Connectors report an empty balance of paid extra allowance like a reached
/// limit, but it blocks no model, so it is called "no credits". A used-up spend
/// limit and a refusal with money left stay as reported.
fn mark_empty_balance(mut pool: Pool) -> Pool {
    let used_up = |limit: &Limit| limit.percentage_used().is_some_and(|used| used >= 100.0);
    let money_left = |limit: &Limit| limit.limit.is_none() && limit.remaining.is_some_and(|left| left > 0.0);
    if PAID_EXTRA_POOLS.contains(&pool.id.as_str())
        && pool.state.as_deref() == Some("exhausted")
        && !pool.limits.iter().any(|limit| used_up(limit) || money_left(limit))
    {
        pool.state = Some("no credits".into());
        for limit in &mut pool.limits {
            limit.status.take_if(|status| status == "exceeded");
        }
    }
    pool
}

/// Decodes `agy usage --json`. It reports what is left, not what is used.
/// `None` means the output has another shape.
fn antigravity_pools(report: &Value) -> Option<Vec<Pool>> {
    let limit = |bucket: &Value| {
        let left = number(bucket, "remaining_fraction");
        let name = text(bucket, "name");
        Some(Limit {
            id: text(bucket, "id")?,
            name: name.map(|name| name.trim_end_matches(" Remaining").to_owned()),
            used_percent: left.map(|left| percent((1.0 - left) * 100.0)),
            remaining: number(bucket, "remaining_amount"),
            window: text(bucket, "window").and_then(|window| match window.as_str() {
                "5h" => Some("PT5H".into()),
                "weekly" => Some("P7D".into()),
                _ => None,
            }),
            resets_at: text(bucket, "reset_time"),
            status: left.filter(|left| *left <= 0.0).map(|_| "exceeded".into()),
            ..Limit::default()
        })
    };
    let groups = report.pointer("/command/data/groups")?.as_array()?;
    let pools = groups.iter().filter_map(|group| {
        let name = text(group, "name")?;
        let limits = items(group, "buckets").filter_map(limit).collect::<Vec<_>>();
        // A group can hold only a description of the plan.
        (!limits.is_empty()).then_some(Pool {
            id: name.clone(),
            name: Some(name),
            state: None,
            limits,
        })
    });
    Some(pools.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn acp_pools_keep_numbers_and_drop_what_describes_the_account() {
        let pools = acp_pools(&json!({"pools": [
            {"poolId": "plan", "label": "Plan\nusage", "description": "Pro of Ann", "url": "https://example.com",
             "state": "available", "meters": [
                {"meterId": "five_hour", "label": "5-hour limit", "usedPercent": 61.98, "window": "PT5H",
                 "resetsAt": "2030-01-01T00:00:00Z", "_meta": {"account": "Ann"}},
                {"label": "without an ID"},
                {"meterId": "odd", "usedPercent": "many"}
            ]},
            {"poolId": "extra", "state": "unavailable", "meters": []},
            "not a pool"
        ]}));
        assert_eq!(pools.len(), 2);
        assert_eq!(pools[0].name.as_deref(), Some("Plan usage"));
        assert_eq!(pools[0].limits.len(), 2);
        assert_eq!(pools[0].limits[0].used_percent, Some(62.0));
        assert_eq!(pools[0].limits[1].used_percent, None);
        assert!(pools[1].limits.is_empty());
        let shown = serde_json::to_string(&pools).expect("JSON");
        assert!(!shown.contains("Ann") && !shown.contains("example.com"), "{shown}");
    }

    #[test]
    fn antigravity_reports_what_is_left_and_it_is_shown_as_used() {
        let report = |groups: Value| json!({"command": {"name": "usage", "data": {"groups": groups}}});
        let pools = antigravity_pools(&report(json!([
            {"name": "Gemini Models", "description": "Plan text", "buckets": [
                {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
                 "remaining_fraction": 0.595, "reset_time": "2030-01-01T00:00:00Z"},
                {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0},
                {"id": "gemini-new", "name": "Unknown", "window": "lunar"}
            ]},
            {"name": "Shared pool", "description": "No numbers"}
        ])))
        .expect("known shape");
        assert_eq!(pools.len(), 1, "a group without limits is left out");
        let [weekly, short, unknown] = pools[0].limits.as_slice() else {
            panic!("three limits: {pools:?}");
        };
        assert_eq!(weekly.name.as_deref(), Some("Weekly Limit"));
        assert_eq!((weekly.used_percent, weekly.window.as_deref()), (Some(40.5), Some("P7D")));
        assert_eq!((short.used_percent, short.status.as_deref()), (Some(100.0), Some("exceeded")));
        assert_eq!((unknown.used_percent, unknown.window.as_deref()), (None, None));

        assert_eq!(antigravity_pools(&report(json!([]))), Some(Vec::new()));
        assert_eq!(antigravity_pools(&json!({"status": "ERROR"})), None);
    }

    #[test]
    fn a_reached_limit_blocks_only_the_models_it_names() {
        let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("date").to_utc();
        let limit = |id: &str, name: &str, used: f64| Limit {
            id: id.into(),
            name: Some(name.into()),
            used_percent: Some(used),
            resets_at: Some("2030-01-01T02:10:00Z".into()),
            ..Limit::default()
        };
        let pool = |id: &str, limits: Vec<Limit>| Pool { id: id.into(), name: Some(id.into()), state: None, limits };
        let family = ["gemini-4-neon Gemini Neon".to_owned(), "claude-opus-5-5 Claude Opus 5.5".to_owned()];
        let reading = Reading::Reported {
            read_at: String::new(),
            pools: vec![pool("Gemini Models", vec![limit("gemini-5h", "Five Hour Limit", 100.0)])],
        };
        let reason = reading.reached_for("gemini-4-neon Gemini Neon", &family, "Antigravity", now).expect("reached");
        assert_eq!(reason, "usage limit reached (Five Hour Limit), resets in 2h 10m");
        assert_eq!(reading.reached_for("claude-opus-5-5", &family, "Antigravity", now), None, "another group is free");

        let codex = Reading::Reported {
            read_at: String::new(),
            pools: vec![pool("codex", vec![limit("weekly", "Weekly limit", 100.0)])],
        };
        let family = ["gpt-6.2-sol 6.2 Sol".to_owned()];
        assert!(codex.reached_for("gpt-6.2-sol", &family, "Codex", now).is_some(), "a limit without a model counts for all");

        let claude = Reading::Reported {
            read_at: String::new(),
            pools: vec![pool("plan", vec![limit("five_hour", "5-hour limit", 40.0), limit("weekly_opus", "Weekly Opus limit", 100.0)])],
        };
        let family = ["opus Opus 5.6".to_owned(), "claude-sonnet-5-5 Sonnet 5.5".to_owned()];
        assert!(claude.reached_for("opus Opus 5.6", &family, "Claude Code", now).is_some());
        assert_eq!(claude.reached_for("claude-sonnet-5-5 Sonnet 5.5", &family, "Claude Code", now), None);
        let whole = Reading::Reported {
            read_at: String::new(),
            pools: vec![pool("Claude Code", vec![limit("weekly", "Weekly limit", 100.0)])],
        };
        assert!(
            whole.reached_for("claude-sonnet-5-5 Sonnet 5.5", &family, "Claude Code", now).is_some(),
            "the connector's own name covers every model"
        );
        assert_eq!(Reading::failed("x").reached_for("opus", &family, "Claude Code", now), None);
    }

    #[test]
    fn paid_extra_allowance_blocks_no_model() {
        let now = Utc::now();
        let reached = |status: Value, model: &str, owner: &str| {
            Reading::reported(acp_pools(&status)).reached_for(model, &[model.to_owned()], owner, now)
        };
        // Codex with a plan and no bought credits, as its adapter reports it.
        let codex = |weekly: u32| {
            json!({"pools": [
                {"poolId": "codex", "state": if weekly < 100 { "available" } else { "exhausted" }, "meters": [
                    {"meterId": "primary", "label": "Weekly limit", "usedPercent": weekly, "window": "P7D"}
                ]},
                {"poolId": "credits", "label": "Credits", "state": "exhausted", "meters": [
                    {"meterId": "balance", "remaining": 0, "unit": "credits", "status": "exceeded"}
                ]}
            ]})
        };
        assert_eq!(reached(codex(25), "gpt-6.2-sol", "Codex"), None);
        assert_eq!(reached(codex(100), "gpt-6.2-sol", "Codex").as_deref(), Some("usage limit reached (codex)"));
        // Claude Code whose extra usage reached its monthly cap.
        let claude = json!({"pools": [
            {"poolId": "plan", "label": "Plan usage", "state": "available", "meters": [
                {"meterId": "seven_day", "label": "Weekly limit", "usedPercent": 14.7}
            ]},
            {"poolId": "extra_usage", "label": "Extra usage", "state": "exhausted", "meters": [
                {"meterId": "monthly_cap", "label": "Monthly spend limit", "usedPercent": 100, "status": "exceeded"}
            ]}
        ]});
        assert_eq!(reached(claude, "claude-opus-5-5", "Claude Code"), None);
    }

    #[test]
    fn only_an_empty_balance_is_called_no_credits() {
        let paid = |id: &str, meters: Value| {
            let status = json!({"pools": [{"poolId": id, "state": "exhausted", "meters": meters}]});
            let pool = acp_pools(&status).remove(0);
            let statuses = pool.limits.into_iter().map(|limit| limit.status).collect::<Vec<_>>();
            (pool.state.unwrap_or_default(), statuses)
        };
        let balance = |left: u32| json!({"meterId": "balance", "remaining": left, "unit": "credits", "status": "exceeded"});
        let exceeded = Some("exceeded".to_owned());
        assert_eq!(paid("credits", json!([balance(0)])), ("no credits".into(), vec![None]));
        assert_eq!(paid("credits", json!([])), ("no credits".into(), vec![]));
        // Claude Code out of credits refuses its spend limit before it is used up.
        let cap = |used: u32| json!({"meterId": "monthly_cap", "usedPercent": used, "status": "exceeded"});
        assert_eq!(paid("extra_usage", json!([cap(12)])), ("no credits".into(), vec![None]));
        assert_eq!(paid("extra_usage", json!([cap(100)])), ("exhausted".into(), vec![exceeded.clone()]));
        let spent = json!({"meterId": "spend_cap", "used": 20, "limit": 20, "status": "exceeded"});
        assert_eq!(paid("credits", json!([balance(0), spent])).0, "exhausted");
        assert_eq!(paid("credits", json!([balance(5)])), ("exhausted".into(), vec![exceeded.clone()]));
        assert_eq!(paid("codex", json!([balance(0)])), ("exhausted".into(), vec![exceeded]), "a plan limit stays one");
    }

    /// Checks one installed connector, for example
    /// `AKERFLUX_LIVE_LIMITS='antigravity=agy acp'`. Sends no prompt and prints
    /// the names of the limits only.
    #[test]
    #[ignore = "set AKERFLUX_LIVE_LIMITS=CONNECTOR=COMMAND and run with --ignored"]
    fn a_signed_in_connector_reports_its_limits() {
        let setup = std::env::var("AKERFLUX_LIVE_LIMITS").expect("AKERFLUX_LIVE_LIMITS");
        let (agent, command) = setup.split_once('=').expect("CONNECTOR=COMMAND");
        let (command, args) = command.split_once(' ').unwrap_or((command, ""));
        let launch = agents::launch_from_fields(command, args, "").expect("launch");
        let folder = tempfile::tempdir().expect("folder");
        match read(AgentId::parse(agent).expect("connector"), launch, folder.path()) {
            Reading::Reported { pools, .. } => {
                assert!(pools.iter().any(|pool| !pool.limits.is_empty()));
                for (pool, limit) in pools.iter().flat_map(|pool| pool.limits.iter().map(move |limit| (pool, limit))) {
                    println!("{agent}: {} / {}, window {:?}", pool.id, limit.id, limit.window);
                }
            }
            other => println!("{agent}: {other:?}"),
        }
    }
}
