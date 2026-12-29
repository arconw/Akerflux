//! What the running indicator says an agent is doing. An activity is named only
//! when the adapter reported it or the command is unmistakable; everything else
//! is neutral. See `docs/running-indicator.md`.

use super::alias_hints::{command_text, shell};
use super::*;
use crate::acp::wire::{Meta, ToolCallId, ToolCallStatus, ToolKind};
use serde_json::Value;
use std::hash::{BuildHasher, RandomState};

/// A phrase stays on screen at least this long.
const HOLD: Duration = Duration::from_secs(3);
/// Thinking and writing end this long after the last chunk.
const STREAM_FRESH: Duration = Duration::from_secs(5);
/// A finished call still counts for this long, while the next one is prepared.
const LINGER: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Activity {
    Thinking,
    Writing,
    Reading,
    Editing,
    Command,
    Tests,
    Build,
    Network,
    Subagents,
    Compacting,
    Other,
}

impl Activity {
    pub(super) const fn phrases(self) -> &'static [&'static str] {
        match self {
            Self::Thinking => &["Pondering…", "Musing…", "Mulling it over…", "Chewing on it…"],
            Self::Writing => &["Composing…", "Writing…", "Putting it into words…", "Scribbling…"],
            Self::Reading => &["Reading…", "Digging in…", "Rummaging…", "Looking around…"],
            Self::Editing => &["Tinkering…", "Editing…", "Chiseling…", "Reshaping…"],
            Self::Command => &[
                "Turning the gears…",
                "Cranking…",
                "Crunching…",
                "Letting the machine work…",
            ],
            Self::Tests => &["Testing…", "Kicking the tires…", "Poking it with a stick…"],
            Self::Build => &["Building…", "Forging…", "Hammering…"],
            Self::Network => &["Fetching…", "Knocking on servers…"],
            Self::Subagents => &["Conducting the orchestra…", "Herding subagents…"],
            Self::Compacting => &["Folding it up…", "Packing light…"],
            Self::Other => &["In the flux…", "Doing its thing…"],
        }
    }
}

#[derive(Default)]
struct Call {
    kind: ToolKind,
    status: ToolCallStatus,
    name: Option<String>,
    title: String,
    input: Option<Value>,
    activity: Option<Activity>,
    order: u64,
    finished: Option<Instant>,
}

/// The latest signals of one turn.
struct Turn {
    ticket: TurnTicket,
    calls: HashMap<ToolCallId, Call>,
    /// The last thought or message chunk.
    stream: Option<(Activity, Instant, u64)>,
    /// The last update that came from a subagent's own session.
    child: Option<Instant>,
}

struct Shown {
    ticket: Option<TurnTicket>,
    activity: Activity,
    phrase: &'static str,
    since: Instant,
}

#[derive(Default)]
pub(super) struct Activities {
    turns: HashMap<ThreadId, Turn>,
    shown: HashMap<ThreadId, Shown>,
    order: u64,
    random: RandomState,
}

impl Activities {
    fn observe(&mut self, ticket: TurnTicket, update: &SessionUpdate, now: Instant) {
        self.order += 1;
        let order = self.order;
        let turn = self.turns.entry(ticket.thread).or_insert_with(|| Turn::new(ticket));
        if turn.ticket != ticket {
            *turn = Turn::new(ticket);
        }
        match update {
            SessionUpdate::AgentThoughtChunk(chunk) => {
                turn.chunk(Activity::Thinking, chunk.meta.as_ref(), now, order);
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                turn.chunk(Activity::Writing, chunk.meta.as_ref(), now, order);
            }
            SessionUpdate::ToolCall(tool) => {
                if from_subagent(tool.meta.as_ref()) {
                    turn.child = Some(now);
                    return;
                }
                let call = turn.call(&tool.tool_call_id, order);
                call.kind = tool.kind;
                call.name = claude_tool(tool.meta.as_ref()).or_else(|| tool.name.clone());
                call.title.clone_from(&tool.title);
                call.merge_input(tool.raw_input.as_ref());
                call.settle(tool.status, now);
            }
            SessionUpdate::ToolCallUpdate(tool) => {
                if from_subagent(tool.meta.as_ref()) {
                    turn.child = Some(now);
                    return;
                }
                let call = turn.call(&tool.tool_call_id, order);
                let fields = &tool.fields;
                call.kind = fields.kind.unwrap_or(call.kind);
                if let Some(name) = claude_tool(tool.meta.as_ref()).or_else(|| fields.name.clone()) {
                    call.name = Some(name);
                }
                if let Some(title) = &fields.title {
                    call.title.clone_from(title);
                }
                call.merge_input(fields.raw_input.as_ref());
                call.settle(fields.status.unwrap_or(call.status), now);
            }
            _ => {}
        }
    }

    fn current(&self, ticket: TurnTicket, now: Instant) -> Activity {
        let Some(turn) = self.turns.get(&ticket.thread).filter(|turn| turn.ticket == ticket) else {
            return Activity::Other;
        };
        let known = |call: &&Call| call.activity.is_some();
        let open = || turn.calls.values().filter(known).filter(|call| call.finished.is_none());
        // The agent waits for its subagent, whatever else runs beside it.
        if open().any(|call| call.activity == Some(Activity::Subagents)) {
            return Activity::Subagents;
        }
        let open = open().max_by_key(|call| call.order);
        let latest = open.or_else(|| {
            turn.calls
                .values()
                .filter(known)
                .filter(|call| {
                    call.finished
                        .is_some_and(|at| now.saturating_duration_since(at) < LINGER)
                })
                .max_by_key(|call| call.order)
        });
        // A call that started after the last chunk ends what the chunk said.
        let newest = turn.calls.values().filter(known).map(|call| call.order).max();
        if let Some((activity, at, order)) = turn.stream
            && now.saturating_duration_since(at) < STREAM_FRESH
            && Some(order) > newest
        {
            return activity;
        }
        if let Some(activity) = latest.and_then(|call| call.activity) {
            return activity;
        }
        if turn
            .child
            .is_some_and(|at| now.saturating_duration_since(at) < STREAM_FRESH)
        {
            return Activity::Subagents;
        }
        Activity::Other
    }

    /// Picks a new phrase when the activity changed and the old one has been
    /// readable long enough. Compaction starts and ends at once.
    fn show(
        &mut self,
        thread: ThreadId,
        ticket: Option<TurnTicket>,
        activity: Activity,
        now: Instant,
    ) -> bool {
        if let Some(shown) = self.shown.get(&thread)
            && shown.ticket == ticket
            && (shown.activity == activity
                || now.saturating_duration_since(shown.since) < HOLD
                    && shown.activity != Activity::Compacting
                    && activity != Activity::Compacting)
        {
            return false;
        }
        self.order += 1;
        let phrases = activity.phrases();
        let pick = self.random.hash_one(self.order) as usize % phrases.len();
        self.shown.insert(
            thread,
            Shown {
                ticket,
                activity,
                phrase: phrases[pick],
                since: now,
            },
        );
        true
    }
}

impl Turn {
    fn new(ticket: TurnTicket) -> Self {
        Self {
            ticket,
            calls: HashMap::new(),
            stream: None,
            child: None,
        }
    }

    fn chunk(&mut self, activity: Activity, meta: Option<&Meta>, now: Instant, order: u64) {
        if from_subagent(meta) {
            self.child = Some(now);
        } else {
            self.stream = Some((activity, now, order));
        }
    }

    fn call(&mut self, id: &ToolCallId, order: u64) -> &mut Call {
        self.calls.entry(id.clone()).or_insert_with(|| Call {
            order,
            ..Call::default()
        })
    }
}

impl Call {
    /// Keeps only what names the activity: inputs can hold whole files.
    fn merge_input(&mut self, input: Option<&Value>) {
        let Some(input) = input.filter(|input| !input.is_null()) else {
            return;
        };
        let mut kept = serde_json::Map::new();
        if let Some(command) = command_text(input).filter(|text| text.len() <= shell::MAX_INPUT) {
            kept.insert("command".into(), command.into());
        }
        for key in ["type", "senderThreadId", "agentThreadId"] {
            if let Some(value) = input.get(key).and_then(Value::as_str) {
                kept.insert(key.into(), value.into());
            }
        }
        if !kept.is_empty() {
            self.input = Some(Value::Object(kept));
        }
    }

    fn settle(&mut self, status: ToolCallStatus, now: Instant) {
        self.status = status;
        self.activity = self.classify();
        match status {
            ToolCallStatus::Completed | ToolCallStatus::Failed => {
                self.finished.get_or_insert(now);
            }
            _ => self.finished = None,
        }
    }

    /// `None` until the call says enough, such as a command without its text.
    fn classify(&self) -> Option<Activity> {
        let field = |key: &str| self.input.as_ref()?.get(key)?.as_str();
        match self.name.as_deref() {
            // Claude Code, OpenCode, Antigravity.
            Some("Agent" | "Task" | "subagent" | "task" | "invoke_subagent") => {
                return Some(Activity::Subagents);
            }
            // OpenCode reports its web search as `other`, Antigravity as a search.
            Some("WebSearch" | "WebFetch" | "websearch" | "webfetch" | "search_web"
                | "read_url_content") => return Some(Activity::Network),
            _ => {}
        }
        // Codex names neither its web search nor its subagent tools.
        if field("type") == Some("webSearch") {
            return Some(Activity::Network);
        }
        if field("agentThreadId").is_some()
            || field("senderThreadId").is_some() && self.title.to_ascii_lowercase().starts_with("wait")
        {
            return Some(Activity::Subagents);
        }
        Some(match self.kind {
            ToolKind::Read | ToolKind::Search => Activity::Reading,
            ToolKind::Edit | ToolKind::Delete | ToolKind::Move => Activity::Editing,
            ToolKind::Fetch => Activity::Network,
            ToolKind::Execute => match field("command") {
                Some(command) => command_activity(command),
                None if self.status == ToolCallStatus::InProgress => Activity::Command,
                None => return None,
            },
            _ => Activity::Other,
        })
    }
}

fn claude_tool(meta: Option<&Meta>) -> Option<String> {
    meta?.get("claudeCode")?
        .get("toolName")?
        .as_str()
        .map(str::to_owned)
}

/// Updates of a subagent that the adapter streams into its parent's session.
fn from_subagent(meta: Option<&Meta>) -> bool {
    meta.is_some_and(|meta| {
        meta.contains_key("opencode/child-session")
            || meta
                .get("claudeCode")
                .is_some_and(|claude| claude.get("parentToolUseId").is_some_and(|id| !id.is_null()))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Test,
    Build,
    Wait,
    Trivial,
    Other,
}

/// Tests, a build or a wait for subagents only when every command that does
/// something is one; quoting that cannot be read stays a plain command.
fn command_activity(command: &str) -> Activity {
    let mut steps = Vec::new();
    if !script_steps(command, 0, &mut steps) {
        return Activity::Command;
    }
    steps.retain(|step| *step != Step::Trivial);
    let all = |wanted: &[Step]| !steps.is_empty() && steps.iter().all(|step| wanted.contains(step));
    if all(&[Step::Build]) {
        Activity::Build
    } else if all(&[Step::Test, Step::Build]) {
        Activity::Tests
    } else if all(&[Step::Wait]) {
        Activity::Subagents
    } else {
        Activity::Command
    }
}

fn script_steps(script: &str, depth: u8, steps: &mut Vec<Step>) -> bool {
    let Some(tokens) = shell::tokenize(script) else {
        return false;
    };
    let mut words = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            shell::Token::Word(word) => words.push(word),
            // A redirection, including `2>&1`, takes the next word as its target.
            shell::Token::Operator(">" | ">>" | "<") => {
                while matches!(tokens.peek(), Some(shell::Token::Operator("&"))) {
                    tokens.next();
                }
                tokens.next();
            }
            shell::Token::Operator(_) => {
                if !words.is_empty() && !command_steps(&words, depth, steps) {
                    return false;
                }
                words.clear();
            }
        }
    }
    words.is_empty() || command_steps(&words, depth, steps)
}

fn command_steps(words: &[String], depth: u8, steps: &mut Vec<Step>) -> bool {
    let mut words = words.iter().map(String::as_str).peekable();
    let program = loop {
        let Some(word) = words.next() else {
            steps.push(Step::Trivial);
            return true;
        };
        if word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        }) {
            continue;
        }
        let name = word.rsplit('/').next().unwrap_or(word);
        // Programs that only run another one: skip them and their options.
        let valued: &[&str] = match name {
            "exec" | "nohup" | "time" | "command" | "env" => &["-u"],
            "nice" => &["-n"],
            "timeout" => &["-k", "-s"],
            "stdbuf" => &["-i", "-o", "-e"],
            "systemd-run" => &["-p", "--property", "--unit", "-u", "-E", "--setenv"],
            "af" | "$AKERFLUX_CLI" if matches!(words.peek(), Some(&("run" | "bg"))) => {
                words.next();
                &[]
            }
            _ => break name,
        };
        while let Some(option) = words.next_if(|word| word.starts_with('-')) {
            if valued.contains(&option) {
                words.next();
            }
        }
        if name == "timeout" {
            words.next();
        }
    };
    let args = words.collect::<Vec<_>>();
    if matches!(program, "sh" | "bash" | "zsh") {
        if let [flags, script, ..] = args[..]
            && matches!(flags, "-c" | "-lc" | "-ec")
            && depth < 3
        {
            return script_steps(script, depth + 1, steps);
        }
        steps.push(Step::Other);
        return true;
    }
    steps.push(step(program, &args));
    true
}

fn step(program: &str, args: &[&str]) -> Step {
    if args.iter().any(|arg| matches!(*arg, "--help" | "--version")) {
        return Step::Other;
    }
    // The first word that is not an option or an option's value.
    let subcommand = |valued: &[&str]| {
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            if valued.contains(&arg) {
                args.next();
            } else if !arg.starts_with('-') && !arg.starts_with('+') {
                return Some((arg, args.next()));
            }
        }
        None
    };
    let sub = subcommand(&[]).map(|(sub, _)| sub);
    match program {
        "cd" | "echo" | "printf" | "true" | ":" | "set" | "unset" | "export" | "ulimit" | "tail"
        | "head" | "grep" | "sed" | "cat" | "tee" | "wc" => Step::Trivial,
        "af" | "$AKERFLUX_CLI" if sub == Some("wait") => Step::Wait,
        "cargo" => match subcommand(&["--config", "--color", "-Z", "-C"]).map(|(sub, _)| sub) {
            Some("test" | "t" | "nextest") if args.contains(&"--no-run") => Step::Build,
            Some("test" | "t" | "nextest") => Step::Test,
            Some("build" | "b" | "check" | "c") => Step::Build,
            _ => Step::Other,
        },
        "npm" | "pnpm" | "yarn" | "bun" => match subcommand(&[]) {
            Some(("test" | "t", _)) => Step::Test,
            Some(("run", Some(script))) if script == "test" || script.starts_with("test:") => {
                Step::Test
            }
            Some(("run", Some(script))) if script == "build" || script.starts_with("build:") => {
                Step::Build
            }
            Some(("build", _)) => Step::Build,
            _ => Step::Other,
        },
        "npx" => match args.split_first() {
            Some((program, args)) if !program.starts_with('-') => step(program, args),
            _ => Step::Other,
        },
        "pytest" | "py.test" | "jest" | "vitest" | "mocha" | "rspec" | "phpunit" | "ctest"
        | "tox" => Step::Test,
        "python" | "python3" if matches!(args, ["-m", "pytest" | "unittest", ..]) => Step::Test,
        "make" | "gmake" | "ninja" => match subcommand(&["-j", "-C", "-f"]).map(|(sub, _)| sub) {
            Some("test" | "check") => Step::Test,
            None | Some("all" | "build") => Step::Build,
            _ => Step::Other,
        },
        "cmake" if args.first() == Some(&"--build") => Step::Build,
        "meson" if sub == Some("test") => Step::Test,
        "meson" if sub == Some("compile") => Step::Build,
        "mvn" if matches!(sub, Some("test" | "verify")) => Step::Test,
        "mvn" if matches!(sub, Some("compile" | "package")) => Step::Build,
        "gradle" | "gradlew" if matches!(sub, Some("test" | "check")) => Step::Test,
        "gradle" | "gradlew" if matches!(sub, Some("build" | "assemble")) => Step::Build,
        "go" | "dotnet" | "swift" | "zig" | "mix" | "deno" | "flutter" => match subcommand(&[]) {
            Some(("test", _)) | Some(("build", Some("test"))) => Step::Test,
            Some(("build" | "compile", _)) => Step::Build,
            _ => Step::Other,
        },
        "docker" if sub == Some("build") => Step::Build,
        "tsc" => Step::Build,
        _ => Step::Other,
    }
}

impl Controller {
    pub(super) fn observe_activity(&mut self, ticket: TurnTicket, update: &SessionUpdate) {
        self.activities.observe(ticket, update, Instant::now());
    }

    /// Brings every running chat's phrase up to date. Returns whether one
    /// changed, so the window repaints.
    pub(super) fn refresh_activities(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let mut running = HashSet::new();
        for thread in &self.chat.threads {
            let ticket = thread.active_ticket();
            let activity = if self.compacting(thread.id) {
                Activity::Compacting
            } else if let Some(ticket) = ticket {
                // A call that waits for permission does not run yet.
                if self.permissions.iter().any(|pending| pending.view.thread == thread.id) {
                    Activity::Other
                } else {
                    self.activities.current(ticket, now)
                }
            } else {
                continue;
            };
            running.insert(thread.id);
            changed |= self.activities.show(thread.id, ticket, activity, now);
        }
        self.activities.shown.retain(|id, _| running.contains(id));
        self.activities.turns.retain(|id, _| running.contains(id));
        changed
    }

    /// The phrase for a running turn, or an empty string.
    pub fn working_phrase(&self, id: ThreadId) -> &'static str {
        if let Some(text) = self.remote_text(id, |view| &view.working) {
            return text;
        }
        self.activities
            .shown
            .get(&id)
            .filter(|shown| shown.activity != Activity::Compacting)
            .map_or("", |shown| shown.phrase)
    }

    pub(super) fn compacting_phrase(&self, id: ThreadId) -> &'static str {
        self.activities
            .shown
            .get(&id)
            .filter(|shown| shown.activity == Activity::Compacting)
            .map_or(Activity::Compacting.phrases()[0], |shown| shown.phrase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ticket() -> TurnTicket {
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        let thread = controller.create_thread(AgentId::ClaudeCode, env!("CARGO_MANIFEST_DIR"));
        super::super::tests::bound_segment(&mut controller, thread);
        let ChatState { threads, ids, .. } = &mut controller.chat;
        threads[0]
            .start_compaction(ids, "/compact")
            .expect("an idle bound chat")
            .ticket()
    }

    fn update(value: Value) -> SessionUpdate {
        serde_json::from_value(value).expect("an ACP session update")
    }

    /// Feeds updates and returns the activity right after the last one.
    fn after(updates: &[Value]) -> Activity {
        let (mut activities, ticket, now) = (Activities::default(), ticket(), Instant::now());
        for value in updates {
            activities.observe(ticket, &update(value.clone()), now);
        }
        activities.current(ticket, now)
    }

    fn call(id: &str, kind: &str, status: &str, input: Value) -> Value {
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "call",
               "kind": kind, "status": status, "rawInput": input})
    }

    fn named(name: &str, kind: &str) -> Value {
        json!({"sessionUpdate": "tool_call", "toolCallId": name, "name": name, "title": name,
               "kind": kind, "status": "pending"})
    }

    fn chunk(kind: &str) -> Value {
        json!({"sessionUpdate": kind, "content": {"type": "text", "text": "hi"}})
    }

    #[test]
    fn acp_kinds_and_adapter_tools_name_the_activity() {
        use Activity::*;
        assert_eq!(after(&[chunk("agent_thought_chunk")]), Thinking);
        assert_eq!(after(&[chunk("agent_message_chunk")]), Writing);
        assert_eq!(after(&[call("1", "read", "pending", json!({}))]), Reading);
        assert_eq!(after(&[call("1", "edit", "pending", json!({}))]), Editing);
        assert_eq!(after(&[call("1", "fetch", "pending", json!({}))]), Network);
        assert_eq!(after(&[call("1", "other", "pending", json!({}))]), Other);
        assert_eq!(after(&[call("1", "think", "pending", json!({}))]), Other);
        // Claude Code.
        let claude = |name: &str, kind: &str, parent: Value| {
            json!({"sessionUpdate": "tool_call", "toolCallId": name, "title": "Task",
                   "kind": kind, "status": "pending",
                   "_meta": {"claudeCode": {"toolName": name, "parentToolUseId": parent}}})
        };
        assert_eq!(after(&[claude("Agent", "think", Value::Null)]), Subagents);
        assert_eq!(
            after(&[claude("Agent", "think", Value::Null), claude("Read", "read", json!("a"))]),
            Subagents
        );
        assert_eq!(after(&[claude("Read", "read", json!("a"))]), Subagents);
        // Codex.
        let search = json!({"type": "webSearch", "query": "x"});
        assert_eq!(after(&[call("1", "search", "in_progress", search)]), Network);
        let mut wait = call("1", "other", "in_progress", json!({"senderThreadId": "a"}));
        wait["title"] = "Wait for agent activity".into();
        assert_eq!(after(&[wait]), Subagents);
        // OpenCode and Antigravity.
        assert_eq!(after(&[named("websearch", "other")]), Network);
        assert_eq!(after(&[named("search_web", "search")]), Network);
        assert_eq!(after(&[named("subagent", "think")]), Subagents);
        assert_eq!(after(&[named("grep", "search")]), Reading);
        let mut child = chunk("agent_message_chunk");
        child["_meta"] = json!({"opencode/child-session": {"id": "s"}});
        assert_eq!(after(&[child]), Subagents);
    }

    #[test]
    fn a_command_is_named_only_once_its_text_is_known() {
        let pending = call("1", "execute", "pending", json!({}));
        assert_eq!(after(&[pending.clone()]), Activity::Other);
        let running = call("1", "execute", "in_progress", json!({}));
        assert_eq!(after(&[running]), Activity::Command);
        let text = json!({"sessionUpdate": "tool_call_update", "toolCallId": "1",
                          "rawInput": {"command": "cargo test"}});
        assert_eq!(after(&[pending, text]), Activity::Tests);
        // Codex wraps the command in a shell, Antigravity names it differently.
        for input in [
            json!({"command": "/bin/bash -lc 'cargo build'"}),
            json!({"CommandLine": "cargo build"}),
        ] {
            assert_eq!(after(&[call("1", "execute", "pending", input)]), Activity::Build);
        }
    }

    #[test]
    fn only_unmistakable_commands_are_tests_builds_or_waits() {
        use Activity::*;
        for (command, expected) in [
            ("cargo test --lib -j 4", Tests),
            ("cd /x && cargo test 2>&1 | tail -20", Tests),
            ("cargo test --no-run", Build),
            ("cargo build && cargo test", Tests),
            ("LIBRARY_PATH=$PWD/x af run sh -c 'unset A; exec systemd-run --user --scope -p MemoryMax=12G cargo test -j 4'", Tests),
            ("timeout -k 5 600 cargo +nightly nextest run", Tests),
            ("npm test", Tests),
            ("npm run build", Build),
            ("python3 -m pytest -q", Tests),
            ("make -j 8", Build),
            ("make check", Tests),
            ("go build ./...", Build),
            ("af wait 12 13 --timeout 60", Subagents),
            ("\"$AKERFLUX_CLI\" wait 12", Subagents),
            ("make clean", Command),
            ("cargo --version", Command),
            ("git commit -m 'cargo test passes'", Command),
            ("echo cargo test", Command),
            ("cargo test && git push", Command),
            ("grep -rn 'cargo test' docs", Command),
            ("cat > x.sh <<'EOF'\ncargo test\nEOF", Command),
            ("./deploy.sh", Command),
            ("curl -sS https://example.com", Command),
        ] {
            assert_eq!(command_activity(command), expected, "{command}");
        }
    }

    #[test]
    fn silence_and_finished_calls_turn_neutral() {
        let (mut activities, ticket, start) = (Activities::default(), ticket(), Instant::now());
        let second = Duration::from_secs(1);
        activities.observe(ticket, &update(chunk("agent_message_chunk")), start);
        assert_eq!(activities.current(ticket, start + second * 4), Activity::Writing);
        assert_eq!(activities.current(ticket, start + second * 5), Activity::Other);
        activities.observe(ticket, &update(call("1", "read", "completed", json!({}))), start);
        assert_eq!(activities.current(ticket, start + second), Activity::Reading);
        assert_eq!(activities.current(ticket, start + second * 2), Activity::Other);
        // Text that follows a running command takes over while it streams.
        activities.observe(ticket, &update(call("2", "edit", "in_progress", json!({}))), start);
        assert_eq!(activities.current(ticket, start), Activity::Editing);
        activities.observe(ticket, &update(chunk("agent_thought_chunk")), start);
        assert_eq!(activities.current(ticket, start), Activity::Thinking);
        assert_eq!(activities.current(ticket, start + second * 9), Activity::Editing);
    }

    #[test]
    fn a_phrase_stays_and_changes_only_with_the_activity() {
        let (mut activities, ticket, start) = (Activities::default(), ticket(), Instant::now());
        let thread = ticket.thread;
        let second = Duration::from_secs(1);
        let phrase = |activities: &Activities| activities.shown[&thread].phrase;
        assert!(activities.show(thread, Some(ticket), Activity::Reading, start));
        let reading = phrase(&activities);
        assert!(Activity::Reading.phrases().contains(&reading));
        assert!(!activities.show(thread, Some(ticket), Activity::Reading, start + second * 60));
        assert_eq!(phrase(&activities), reading);
        assert!(activities.show(thread, Some(ticket), Activity::Editing, start + second * 60));
        assert!(!activities.show(thread, Some(ticket), Activity::Tests, start + second * 62));
        assert!(Activity::Editing.phrases().contains(&phrase(&activities)));
        assert!(activities.show(thread, Some(ticket), Activity::Tests, start + second * 63));
        assert!(activities.show(thread, Some(ticket), Activity::Compacting, start + second * 63));
        assert!(activities.show(thread, Some(ticket), Activity::Other, start + second * 63));
    }
}
