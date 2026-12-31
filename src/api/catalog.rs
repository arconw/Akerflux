//! The stable application operation catalog shared by the CLI, local IPC and
//! later extension surfaces.

use serde::Serialize;
use serde_json::{Value, json};

/// The application operation surface version. It only changes when an existing
/// command's meaning or shape changes incompatibly.
pub const API_VERSION: u32 = 1;
pub const PROTOCOL: &str = "jsonrpc-2.0";

/// One discoverable command. Schemas are JSON Schema fragments so a client can
/// validate and document calls without a copy of this crate.
#[derive(Clone, Debug, Serialize)]
pub struct OperationSpec {
    pub id: &'static str,
    pub group: &'static str,
    pub summary: &'static str,
    pub params: Value,
    pub result: Value,
    #[serde(rename = "async")]
    pub asynchronous: bool,
    pub owner_only: bool,
}

fn empty_params() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn params(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn result(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": true
    })
}

fn spec(
    id: &'static str,
    group: &'static str,
    summary: &'static str,
    params: Value,
    result: Value,
    asynchronous: bool,
    owner_only: bool,
) -> OperationSpec {
    OperationSpec {
        id,
        group,
        summary,
        params,
        result,
        asynchronous,
        owner_only,
    }
}

fn int() -> Value {
    json!({ "type": "integer", "minimum": 1 })
}

fn string() -> Value {
    json!({ "type": "string" })
}

fn boolean() -> Value {
    json!({ "type": "boolean" })
}

/// Models in priority order, as roles and groups keep them.
fn setups() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": { "connector": string(), "model": string(), "effort": string() },
            "required": ["connector"],
            "additionalProperties": false
        }
    })
}

fn object() -> Value {
    json!({ "type": "object" })
}

/// Every operation accepted by the local dispatcher, in stable group order.
#[must_use]
pub fn operations() -> Vec<OperationSpec> {
    vec![
        spec(
            "system.version",
            "system",
            "Report the application, API and event versions plus supported capabilities.",
            empty_params(),
            result(
                json!({
                    "app_version": string(),
                    "build": object(),
                    "api_version": int(),
                    "protocol": string(),
                    "instance": string(),
                    "endpoint": string(),
                    "profile": string(),
                    "caller": object(),
                    "capabilities": object()
                }),
                &[
                    "app_version",
                    "api_version",
                    "protocol",
                    "instance",
                    "endpoint",
                    "profile",
                    "caller",
                    "capabilities",
                ],
            ),
            false,
            false,
        ),
        spec(
            "catalog.list",
            "system",
            "List stable command IDs, groups, schemas and capability flags.",
            params(json!({ "group": string() }), &[]),
            result(
                json!({
                    "version": int(),
                    "protocol": string(),
                    "operations": json!({ "type": "array" }),
                    "groups": json!({ "type": "array" }),
                    "errors": json!({ "type": "array" }),
                    "events": object(),
                    "capabilities": object()
                }),
                &[
                    "version",
                    "protocol",
                    "operations",
                    "groups",
                    "errors",
                    "events",
                    "capabilities",
                ],
            ),
            false,
            false,
        ),
        spec(
            "host.status",
            "system",
            "Report the running host endpoint, profile and process identity.",
            empty_params(),
            result(
                json!({
                    "endpoint": string(),
                    "profile": string(),
                    "pid": int(),
                    "instance": string(),
                    "started_at": int()
                }),
                &["endpoint", "profile", "pid", "instance"],
            ),
            false,
            true,
        ),
        spec(
            "host.stop",
            "system",
            "Ask the owning host to save and exit. With exit, its windows close too, like Exit Akerflux in the tray.",
            params(json!({ "exit": boolean() }), &[]),
            result(json!({ "stopping": boolean() }), &["stopping"]),
            false,
            true,
        ),
        spec(
            "host.stop_connection",
            "system",
            "Stop an idle host or return its instance for confirmation. Confirming can stop only that instance.",
            params(json!({ "confirmed_instance": string() }), &[]),
            result(json!({ "stopping": boolean(), "instance": string() }), &["stopping"]),
            false,
            true,
        ),
        spec(
            "threads.list",
            "threads",
            "List locally known threads and the current selection.",
            empty_params(),
            result(
                json!({
                    "threads": json!({ "type": "array" }),
                    "selection": json!({ "type": ["integer", "null"] })
                }),
                &["threads", "selection"],
            ),
            false,
            false,
        ),
        spec(
            "threads.resolve",
            "threads",
            "Resolve a thread ID to metadata without reading its transcript; out-of-scope targets require approval before existence is checked.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "thread": object() }), &["thread"]),
            false,
            false,
        ),
        spec(
            "threads.create",
            "threads",
            "Create and select a thread with an explicit agent and workspace.",
            params(
                json!({ "agent": string(), "workspace": string() }),
                &["agent", "workspace"],
            ),
            result(json!({ "thread": object() }), &["thread"]),
            false,
            false,
        ),
        spec(
            "threads.select",
            "threads",
            "Select an existing thread.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "selection": int() }), &["selection"]),
            false,
            false,
        ),
        spec(
            "threads.read",
            "threads",
            "Read one thread, its transcript, queue, session options, diff and pending approval; out-of-scope targets require approval before existence is checked.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({
                    "thread": object(),
                    "state": string(),
                    "queue": json!({ "type": "array" }),
                    "anchors": json!({ "type": "array" }),
                    "permission": json!({ "type": ["object", "null"] }),
                    "config": object(),
                    "diff": json!({ "type": ["object", "null"] }),
                    "capabilities": object()
                }),
                &[
                    "thread",
                    "state",
                    "queue",
                    "anchors",
                    "config",
                    "capabilities",
                ],
            ),
            false,
            false,
        ),
        spec(
            "threads.rename",
            "threads",
            "Rename a thread locally.",
            params(
                json!({ "thread": int(), "title": string() }),
                &["thread", "title"],
            ),
            result(json!({ "thread": object() }), &["thread"]),
            false,
            false,
        ),
        spec(
            "threads.edit",
            "threads",
            "Apply a title and optionally prepare a different agent binding.",
            params(
                json!({
                    "thread": int(),
                    "title": string(),
                    "agent": string(),
                    "carry_context": boolean()
                }),
                &["thread", "title"],
            ),
            result(
                json!({
                    "thread": object(),
                    "cli_change_pending": boolean(),
                    "error": json!({ "type": ["string", "null"] })
                }),
                &["thread", "cli_change_pending"],
            ),
            true,
            false,
        ),
        spec(
            "threads.switch",
            "threads",
            "Prepare a new agent binding for an idle thread.",
            params(
                json!({
                    "thread": int(),
                    "agent": string(),
                    "carry_context": boolean()
                }),
                &["thread", "agent"],
            ),
            result(
                json!({
                    "thread": object(),
                    "cli_change_pending": boolean(),
                    "error": json!({ "type": ["string", "null"] })
                }),
                &["thread", "cli_change_pending"],
            ),
            true,
            false,
        ),
        spec(
            "threads.fork",
            "threads",
            "Create an independent thread anchored at a completed turn.",
            params(
                json!({
                    "thread": int(),
                    "title": string(),
                    "agent": string(),
                    "anchor": int()
                }),
                &["thread", "anchor"],
            ),
            result(json!({ "thread": object() }), &["thread"]),
            false,
            false,
        ),
        spec(
            "threads.delete",
            "threads",
            "Delete a thread and stop its adapters.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({
                    "deleted": boolean(),
                    "selection": json!({ "type": ["integer", "null"] })
                }),
                &["deleted"],
            ),
            false,
            false,
        ),
        spec(
            "threads.send",
            "threads",
            "Send a prompt to a thread or append it to the thread queue. A chat caller gets a peer receipt with status, queue_entry, peer_message_id and thread.id; the receipt grants no transcript access. A busy chat gets the message of a chat caller in its running turn when a tool call ends, where its connector can steer; with after_turn it waits for the turn to end. With replace, the chat caller's own messages still queued there are dropped and listed in replaced.",
            params(
                json!({ "thread": int(), "text": string(), "replace": boolean(), "after_turn": boolean() }),
                &["thread", "text"],
            ),
            result(
                json!({
                    "status": string(),
                    "replaced": json!({ "type": "array" }),
                    "queue_entry": json!({ "type": ["integer", "null"] }),
                    "peer_message_id": json!({ "type": ["string", "null"] }),
                    "thread": object()
                }),
                &["status", "thread"],
            ),
            true,
            false,
        ),
        spec(
            "threads.subscribe",
            "threads",
            "Receive metadata-only completion updates from an authorized peer chat.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "threads.unsubscribe",
            "threads",
            "Stop receiving completion updates from an addressed peer chat.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "threads.stop",
            "threads",
            "Stop the active turn and pause automatic queue dispatch.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "status": string() }), &["status"]),
            true,
            false,
        ),
        spec(
            "threads.compact",
            "threads",
            "Run the adapter-advertised compact command when available.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "status": string() }), &["status"]),
            true,
            false,
        ),
        spec(
            "queue.list",
            "queue",
            "List queued prompts for a thread.",
            params(json!({ "thread": int() }), &["thread"]),
            result(json!({ "queue": json!({ "type": "array" }) }), &["queue"]),
            false,
            false,
        ),
        spec(
            "queue.edit",
            "queue",
            "Replace the text of one queued prompt.",
            params(
                json!({ "thread": int(), "entry": int(), "text": string() }),
                &["thread", "entry", "text"],
            ),
            result(json!({ "queue": json!({ "type": "array" }) }), &["queue"]),
            false,
            false,
        ),
        spec(
            "queue.remove",
            "queue",
            "Remove one queued prompt.",
            params(
                json!({ "thread": int(), "entry": int() }),
                &["thread", "entry"],
            ),
            result(
                json!({
                    "removed": boolean(),
                    "queue": json!({ "type": "array" })
                }),
                &["removed", "queue"],
            ),
            false,
            false,
        ),
        spec(
            "queue.send_now",
            "queue",
            "Promote a queued prompt and start it after the active turn.",
            params(
                json!({ "thread": int(), "entry": int() }),
                &["thread", "entry"],
            ),
            result(
                json!({
                    "status": string(),
                    "queue": json!({ "type": "array" })
                }),
                &["status", "queue"],
            ),
            true,
            false,
        ),
        spec(
            "workspace.set",
            "workspace",
            "Set an absolute workspace before the first prompt.",
            params(
                json!({ "thread": int(), "workspace": string() }),
                &["thread", "workspace"],
            ),
            result(
                json!({
                    "thread": object(),
                    "diff": json!({ "type": ["object", "null"] })
                }),
                &["thread"],
            ),
            false,
            false,
        ),
        spec(
            "diff.get",
            "workspace",
            "Return the latest workspace diff snapshot.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({ "diff": json!({ "type": ["object", "null"] }) }),
                &["diff"],
            ),
            false,
            false,
        ),
        spec(
            "diff.refresh",
            "workspace",
            "Start a read-only workspace diff refresh.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({
                    "diff": json!({ "type": ["object", "null"] }),
                    "loading": boolean()
                }),
                &["loading"],
            ),
            true,
            false,
        ),
        spec(
            "subagents.connectors",
            "subagents",
            "List enabled connectors that can start a subagent chat.",
            empty_params(),
            result(json!({"connectors": {"type": "array"}}), &["connectors"]),
            false,
            false,
        ),
        spec(
            "subagents.list",
            "subagents",
            "List the caller's subagent chats.",
            empty_params(),
            result(json!({"threads": {"type": "array"}}), &["threads"]),
            false,
            false,
        ),
        spec(
            "subagents.limits",
            "subagents",
            "Report the usage limits of the connectors that the caller's subagents use, as far as each connector reports them. Starts each connector for a moment without a prompt; an answer is repeated for one minute.",
            empty_params(),
            result(json!({"connectors": {"type": "array"}}), &["connectors"]),
            false,
            false,
        ),
        spec(
            "limits.subscribe",
            "limits",
            "Wake this chat when a connector's quota reaches the percentage used or resets. The host checks the quota without sending a model prompt and reports if it has no measurable limits.",
            params(json!({ "connector": string(), "threshold": json!({ "type": "integer", "minimum": 1, "maximum": 100 }) }), &["connector", "threshold"]),
            result(json!({ "subscribed": boolean(), "name": string(), "threshold": int(), "message": string() }), &["subscribed", "name"]),
            false,
            false,
        ),
        spec(
            "limits.unsubscribe",
            "limits",
            "Stop this chat's threshold and reset updates for the connector.",
            params(json!({ "connector": string() }), &["connector"]),
            result(json!({ "subscribed": boolean(), "name": string() }), &["subscribed", "name"]),
            false,
            false,
        ),
        spec(
            "subagents.setups",
            "subagents",
            "The models of a project role in priority order, or of a group: the role's own, else those of group or of its one group with models. Each says whether it is available: its connector is enabled, the model catalog has its model and effort, and the connector reports no reached limit for it. From from on, entries are checked until the first available one; all checks every entry.",
            params(json!({"role": string(), "group": string(), "from": json!({"type": "integer", "minimum": 0}), "all": boolean()}), &["role"]),
            result(json!({"setups": {"type": "array"}}), &["setups"]),
            false,
            false,
        ),
        spec(
            "subagents.create",
            "subagents",
            "Start a child chat with an enabled connector and optional model and reasoning effort IDs. With role it gets the standing rules of that project role. With worktree it works in a new Git worktree of this name.",
            params(
                json!({"agent": string(), "title": string(), "model": string(), "effort": string(), "role": string(), "worktree": string(), "configuration": object()}),
                &["agent", "title"],
            ),
            result(json!({"thread": object()}), &["thread"]),
            true,
            false,
        ),
        spec(
            "subagents.read",
            "subagents",
            "Read a chat's transcript and advertised session options. With list, return a message index (number, type, author, first line), optionally of one type. With message, return only that message.",
            params(
                json!({"thread": int(), "list": boolean(), "type": string(), "message": int()}),
                &["thread"],
            ),
            result(
                json!({
                    "thread": object(),
                    "messages": json!({ "type": "array" }),
                    "message": object()
                }),
                &["thread"],
            ),
            false,
            false,
        ),
        spec(
            "subagents.send",
            "subagents",
            "Send a prompt to a child chat or add it to the queue. A busy child gets a queued message in its running turn when a tool call ends, where its connector can steer; with after_turn it waits for the turn to end. With replace, your own messages still queued there are dropped and listed in replaced. With urgent, the message goes into the running turn of your own child right away, or waits at the front of the queue when that cannot be done; an idle child starts with it.",
            params(
                json!({"thread": int(), "text": string(), "replace": boolean(), "urgent": boolean(), "after_turn": boolean()}),
                &["thread", "text"],
            ),
            result(
                json!({
                    "status": string(),
                    "replaced": json!({ "type": "array" }),
                    "queue_entry": int(),
                    "thread": object()
                }),
                &["status", "thread"],
            ),
            true,
            false,
        ),
        spec(
            "subagents.edit",
            "subagents",
            "Replace the text of a message you sent to your own child chat while it still waits in the queue. entry is the queue_entry returned by subagents.send.",
            params(
                json!({"thread": int(), "entry": int(), "text": string()}),
                &["thread", "entry", "text"],
            ),
            result(
                json!({"queue_entry": int(), "thread": object()}),
                &["queue_entry", "thread"],
            ),
            false,
            false,
        ),
        spec(
            "subagents.team",
            "subagents",
            "Ask the user once to let the listed child chats message each other. After approval, messages between two members need no further approval. It grants no transcript access.",
            params(
                json!({"threads": { "type": "array", "items": int() }}),
                &["threads"],
            ),
            result(
                json!({"team": json!({ "type": "array" }), "status": string()}),
                &["team", "status"],
            ),
            false,
            false,
        ),
        spec(
            "subagents.stop",
            "subagents",
            "Stop one child turn and the processes that child started, or with all, every running subchat your workspace policy or an exact approval already covers. Bulk Stop skips other chats without a request. Children stay alive and can be resumed with a later prompt.",
            params(json!({ "thread": int(), "all": boolean() }), &[]),
            result(
                json!({
                    "thread": int(),
                    "status": string(),
                    "stopped": int(),
                    "results": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "thread": int(),
                                "title": string(),
                                "status_before": string(),
                                "status_after": string(),
                                "processes": { "type": "array" }
                            },
                            "required": ["thread", "title", "status_before", "status_after"],
                            "additionalProperties": false
                        }
                    }
                }),
                &[],
            ),
            true,
            false,
        ),
        spec(
            "subagents.delete",
            "subagents",
            "Stop and delete one of the caller's child chats.",
            params(json!({"thread": int()}), &["thread"]),
            result(json!({"deleted": boolean(), "worktree": json!({ "type": ["string", "null"] })}), &["deleted"]),
            false,
            false,
        ),
        spec(
            "sessions.list",
            "sessions",
            "List adapter sessions for import, or request the next page. Returns the caller's opaque listing_id for this generation; pass it with an index to sessions.import.",
            params(json!({ "agent": string(), "more": boolean() }), &["agent"]),
            result(
                json!({
                    "started": boolean(),
                    "status": string(),
                    "agent": json!({ "type": ["string", "null"] }),
                    "listing_id": json!({ "type": ["string", "null"] }),
                    "sessions": json!({ "type": "array" }),
                    "next_cursor": json!({ "type": ["string", "null"] }),
                    "loading": boolean(),
                    "unsupported": boolean(),
                    "error": json!({ "type": ["string", "null"] })
                }),
                &[
                    "started",
                    "status",
                    "listing_id",
                    "sessions",
                    "loading",
                    "unsupported",
                ],
            ),
            true,
            false,
        ),
        spec(
            "sessions.state",
            "sessions",
            "Read the authenticated caller's latest import listing state without starting another listing. Returns its listing_id, or null when no current listing exists.",
            empty_params(),
            result(
                json!({
                    "status": string(),
                    "agent": json!({ "type": ["string", "null"] }),
                    "listing_id": json!({ "type": ["string", "null"] }),
                    "sessions": json!({ "type": "array" }),
                    "next_cursor": json!({ "type": ["string", "null"] }),
                    "loading": boolean(),
                    "unsupported": boolean(),
                    "error": json!({ "type": ["string", "null"] })
                }),
                &["status", "listing_id", "sessions", "loading", "unsupported"],
            ),
            false,
            false,
        ),
        spec(
            "sessions.resolve",
            "sessions",
            "Resolve an ACP session ID to metadata without selecting a chat or reading its transcript; out-of-scope targets require approval before existence is checked.",
            params(
                json!({
                    "agent": string(),
                    "session_id": string(),
                    "workspace": string()
                }),
                &["agent", "session_id", "workspace"],
            ),
            result(json!({ "session": object() }), &["session"]),
            false,
            false,
        ),
        spec(
            "sessions.import",
            "sessions",
            "Materialize one adapter row by index, or several rows by indexes, using the listing ID that issued them. CLI: sessions import INDEX... --listing-id ID. An expired, replaced, closed or foreign listing ID returns conflict (-32003, exit 5) with 'Session listing changed or expired. List sessions again.' and changes nothing. A well-formed index absent from the current listing returns not_found (-32002, exit 5); malformed, repeated or empty indexes return invalid_argument (-32602, exit 2). A batch validates once, imports in request order and reports per-row results; exit 5 when any row failed.",
            params(
                json!({
                    "index": json!({ "type": "integer", "minimum": 0 }),
                    "indexes": json!({
                        "type": "array",
                        "minItems": 1,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 0 }
                    }),
                    "listing_id": string()
                }),
                &["listing_id"],
            ),
            result(
                json!({
                    "thread": object(),
                    "import": object(),
                    "results": json!({ "type": "array" }),
                    "imported": json!({ "type": "integer" }),
                    "failed": json!({ "type": "integer" })
                }),
                &[],
            ),
            false,
            false,
        ),
        spec(
            "sessions.reconnect",
            "sessions",
            "Reopen a bound ACP session for an idle thread.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({ "thread": object(), "status": string() }),
                &["thread", "status"],
            ),
            true,
            false,
        ),
        spec(
            "agents.list",
            "agents",
            "List configured adapters, availability and launch fields.",
            empty_params(),
            result(
                json!({
                    "agents": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": string(),
                                "default_mode": string(),
                                "modes": json!({ "type": "array" }),
                                "peer_send": {"type":"string", "enum":["default", "approval", "deny"]}
                            }
                        }
                    }
                }),
                &["agents"],
            ),
            false,
            false,
        ),
        spec(
            "agents.config",
            "agents",
            "Update one adapter's enabled state, steering switch, default mode and launch fields. An empty default mode leaves the choice to the adapter.",
            params(
                json!({
                    "agent": string(),
                    "enabled": boolean(),
                    "steering": boolean(),
                    "default_mode": string(),
                    "command": string(),
                    "args": string(),
                    "env": string(),
                    "peer_send": json!({"type":"string", "enum":["default", "approval", "deny"]})
                }),
                &["agent"],
            ),
            result(
                json!({
                    "agent": {
                        "type": "object",
                        "properties": {
                            "id": string(),
                            "default_mode": string(),
                            "modes": json!({ "type": "array" }),
                            "peer_send": {"type":"string", "enum":["default", "approval", "deny"]}
                        }
                    }
                }),
                &["agent"],
            ),
            false,
            true,
        ),
        spec(
            "agents.check",
            "agents",
            "Run a bounded ACP initialize handshake for an adapter on a worker.",
            params(
                json!({
                    "agent": string(),
                    "timeout_ms": json!({ "type": "integer", "minimum": 1 })
                }),
                &["agent"],
            ),
            result(
                json!({
                    "agent": string(),
                    "available": boolean(),
                    "protocol_version": json!({ "type": ["integer", "null"] }),
                    "agent_info": json!({ "type": ["object", "null"] }),
                    "capabilities": json!({ "type": ["object", "null"] }),
                    "auth_methods": json!({ "type": "array" }),
                    "error": json!({ "type": ["string", "null"] })
                }),
                &["agent", "available"],
            ),
            true,
            false,
        ),
        spec(
            "agents.catalog",
            "agents",
            "Report the pinned managed packages supported by this OS and architecture.",
            empty_params(),
            result(
                json!({ "target": string(), "agents": json!({ "type": "array" }) }),
                &["target", "agents"],
            ),
            false,
            false,
        ),
        spec(
            "models.list",
            "models",
            "List the model catalog: for each enabled connector its models, with provider, efforts and other settings, read without a chat. A list older than one hour, or one read with another command or Env, is refreshed in the background while the old one is returned with refreshing true. With connector, only that connector; provider, search and model narrow its models.",
            params(json!({ "connector": string(), "provider": string(), "search": string(), "model": string() }), &[]),
            result(json!({ "connectors": json!({ "type": "array" }) }), &["connectors"]),
            false,
            false,
        ),
        spec(
            "models.refresh",
            "models",
            "Read the models of all enabled connectors again, or of one connector. Agents refresh a connector only when the model they want is not in its models.list. Returns at once; models.list reports refreshing until each one is done. A failed refresh keeps the last list.",
            params(json!({ "connector": string() }), &[]),
            result(json!({ "connectors": json!({ "type": "array" }) }), &["connectors"]),
            false,
            false,
        ),
        spec(
            "agents.install",
            "agents",
            "Start a verified managed installation and ACP check on a worker.",
            params(json!({ "agent": string() }), &["agent"]),
            result(json!({ "install": object() }), &["install"]),
            true,
            false,
        ),
        spec(
            "agents.install.status",
            "agents",
            "Report managed installation progress, selection and the last check.",
            params(json!({ "agent": string() }), &["agent"]),
            result(json!({ "install": object() }), &["install"]),
            false,
            false,
        ),
        spec(
            "agents.install.cancel",
            "agents",
            "Cancel a running managed installation without changing the selected launch.",
            params(json!({ "agent": string() }), &["agent"]),
            result(json!({ "install": object() }), &["install"]),
            false,
            false,
        ),
        spec(
            "skills.list",
            "skills",
            "List profile skills as metadata; non-owner callers see enabled skills only and bodies are omitted.",
            empty_params(),
            result(json!({ "skills": json!({ "type": "array" }) }), &["skills"]),
            false,
            false,
        ),
        spec(
            "skills.show",
            "skills",
            "Expand one skill by exact normalized name and return its Markdown body; disabled skills stay hidden from non-owners. With name akerflux and part, return that part of the bundled Akerflux skill.",
            params(json!({ "name": string(), "part": string() }), &["name"]),
            result(
                json!({
                    "skill": object(),
                    "content": string()
                }),
                &["skill", "content"],
            ),
            false,
            false,
        ),
        spec(
            "skills.add",
            "skills",
            "Add a validated unique profile skill enabled by default.",
            params(
                json!({
                    "name": string(),
                    "description": string(),
                    "body": string(),
                    "enabled": boolean()
                }),
                &["name", "description", "body"],
            ),
            result(json!({ "skill": object() }), &["skill"]),
            false,
            false,
        ),
        spec(
            "skills.edit",
            "skills",
            "Update one skill's optional new name, description or Markdown body.",
            params(
                json!({
                    "name": string(),
                    "new_name": string(),
                    "description": string(),
                    "body": string()
                }),
                &["name"],
            ),
            result(json!({ "skill": object() }), &["skill"]),
            false,
            false,
        ),
        spec(
            "skills.enable",
            "skills",
            "Enable one profile skill for agents.",
            params(json!({ "name": string() }), &["name"]),
            result(json!({ "skill": object() }), &["skill"]),
            false,
            false,
        ),
        spec(
            "skills.disable",
            "skills",
            "Disable one profile skill without deleting it.",
            params(json!({ "name": string() }), &["name"]),
            result(json!({ "skill": object() }), &["skill"]),
            false,
            false,
        ),
        spec(
            "skills.delete",
            "skills",
            "Delete one profile skill.",
            params(json!({ "name": string() }), &["name"]),
            result(
                json!({ "deleted": boolean(), "name": string() }),
                &["deleted", "name"],
            ),
            false,
            false,
        ),
        spec(
            "session.options",
            "session",
            "Report live adapter options, usage and compact availability.",
            params(json!({ "thread": int() }), &["thread"]),
            result(
                json!({
                    "options": json!({ "type": "array" }),
                    "usage": json!({ "type": ["object", "null"] }),
                    "can_compact": boolean()
                }),
                &["options", "can_compact"],
            ),
            false,
            false,
        ),
        spec(
            "session.configure",
            "session",
            "Submit a live adapter option change by stable option ID.",
            params(
                json!({
                    "thread": int(),
                    "option": string(),
                    "value": json!({ "type": ["string", "boolean"] })
                }),
                &["thread", "option", "value"],
            ),
            result(
                json!({ "options": json!({ "type": "array" }) }),
                &["options"],
            ),
            true,
            false,
        ),
        spec(
            "preferences.get",
            "preferences",
            "Read persisted application preferences.",
            empty_params(),
            result(json!({ "preferences": object() }), &["preferences"]),
            false,
            false,
        ),
        spec(
            "preferences.set",
            "preferences",
            "Replace one or more validated application preferences.",
            params(json!({ "preferences": object() }), &["preferences"]),
            result(json!({ "preferences": object() }), &["preferences"]),
            false,
            false,
        ),
        spec(
            "events.subscribe",
            "events",
            "Subscribe to ordered scoped change events, with replay or resync.",
            params(
                json!({
                    "scopes": json!({ "type": "array", "items": string() }),
                    "last_seq": json!({ "type": "integer", "minimum": 0 }),
                    "instance": string()
                }),
                &[],
            ),
            result(
                json!({
                    "subscribed": boolean(),
                    "seq": json!({ "type": "integer", "minimum": 0 }),
                    "instance": string(),
                    "resync": boolean(),
                    "replay": json!({ "type": "array" }),
                    "state": json!({ "type": ["object", "null"] })
                }),
                &["subscribed", "seq", "instance", "resync", "replay"],
            ),
            false,
            false,
        ),
        spec(
            "events.unsubscribe",
            "events",
            "Stop event delivery for this connection.",
            empty_params(),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "permissions.list",
            "permissions",
            "List pending adapter approvals without deciding them.",
            params(json!({ "thread": int() }), &[]),
            result(
                json!({ "permissions": json!({ "type": "array" }) }),
                &["permissions"],
            ),
            false,
            false,
        ),
        spec(
            "permissions.resolve",
            "permissions",
            "Resolve or cancel one pending approval as the authorized owner.",
            params(
                json!({
                    "thread": int(),
                    "permission": int(),
                    "choice": json!({ "type": "integer", "minimum": 0 }),
                    "cancel": boolean()
                }),
                &["thread", "permission"],
            ),
            result(json!({ "resolved": boolean() }), &["resolved"]),
            false,
            true,
        ),
        spec(
            "permissions.request",
            "permissions",
            "Submit or reuse an approval request for one exact authenticated scope.",
            params(
                json!({
                    "capability": string(),
                    "target": string(),
                    "scope": string(),
                    "reason": string()
                }),
                &["capability", "target", "scope", "reason"],
            ),
            result(json!({ "request": object() }), &["request"]),
            false,
            false,
        ),
        spec(
            "permissions.requests",
            "permissions",
            "List approval requests belonging to the authenticated identity, including requests from an unbound terminal credential.",
            empty_params(),
            result(
                json!({ "requests": json!({ "type": "array" }) }),
                &["requests"],
            ),
            false,
            false,
        ),
        spec(
            "permissions.status",
            "permissions",
            "Read one approval request if it belongs to the authenticated caller or owner.",
            params(json!({ "request_id": string() }), &["request_id"]),
            result(json!({ "request": object() }), &["request"]),
            false,
            false,
        ),
        spec(
            "permissions.pending",
            "permissions",
            "List all pending approval requests, including requests from credentials not bound to a chat.",
            empty_params(),
            result(
                json!({ "requests": json!({ "type": "array" }) }),
                &["requests"],
            ),
            false,
            true,
        ),
        spec(
            "permissions.approve",
            "permissions",
            "Approve one request at its exact requested scope and issue its grant.",
            params(
                json!({ "request_id": string(), "scope": string() }),
                &["request_id", "scope"],
            ),
            result(
                json!({ "request": object(), "grant": object() }),
                &["request", "grant"],
            ),
            false,
            true,
        ),
        spec(
            "permissions.deny",
            "permissions",
            "Record a final denial for one pending approval request.",
            params(
                json!({ "request_id": string(), "scope": string() }),
                &["request_id", "scope"],
            ),
            result(json!({ "request": object() }), &["request"]),
            false,
            true,
        ),
        spec(
            "permissions.audit",
            "permissions",
            "List approval lifecycle audit events in recorded order.",
            empty_params(),
            result(json!({ "events": json!({ "type": "array" }) }), &["events"]),
            false,
            true,
        ),
        spec(
            "grant.issue",
            "grants",
            "Issue a revocable scoped terminal grant to an agent caller.",
            params(
                json!({
                    "caller": string(),
                    "agent": string(),
                    "allow": json!({ "type": "array", "items": string() }),
                    "label": string(),
                    "expires_in": json!({ "type": "integer", "minimum": 1 }),
                    "inject": boolean()
                }),
                &["caller", "allow"],
            ),
            result(
                json!({ "grant": object(), "token": string() }),
                &["grant", "token"],
            ),
            false,
            true,
        ),
        spec(
            "grant.list",
            "grants",
            "List persisted terminal grants, or approval grants when requested.",
            params(json!({ "approvals": boolean() }), &[]),
            result(json!({ "grants": json!({ "type": "array" }) }), &["grants"]),
            false,
            true,
        ),
        spec(
            "grant.revoke",
            "grants",
            "Revoke a terminal grant immediately.",
            params(json!({ "grant": string() }), &["grant"]),
            result(json!({ "grant": object() }), &["grant"]),
            false,
            true,
        ),
        spec(
            "terminal.policy",
            "terminal",
            "Report the persisted agent terminal command policy, groups and action states.",
            empty_params(),
            result(
                json!({
                    "allow_all": boolean(),
                    "allow": json!({ "type": "array", "items": string() }),
                    "groups": json!({ "type": "array" }),
                    "entries": json!({ "type": "array" }),
                    "default_deny": json!({ "type": "array" })
                }),
                &["allow", "groups"],
            ),
            false,
            true,
        ),
        spec(
            "terminal.set",
            "terminal",
            "Replace the agent terminal command policy with exact actions or expanded groups.",
            params(
                json!({
                    "allow": json!({ "type": "array", "items": string() })
                }),
                &["allow"],
            ),
            result(
                json!({
                    "allow_all": boolean(),
                    "allow": json!({ "type": "array", "items": string() }),
                    "groups": json!({ "type": "array" })
                }),
                &["allow", "groups"],
            ),
            false,
            true,
        ),
        spec(
            "mcp.connections.list",
            "mcp",
            "List MCP connections available to this chat.",
            empty_params(),
            result(json!({"connections": json!({"type": "array"})}), &["connections"]),
            false,
            false,
        ),
        spec(
            "mcp.connections.search",
            "mcp",
            "Find profile MCP connections by name or short description.",
            params(json!({"query": string()}), &[]),
            result(json!({"connections": json!({"type": "array"})}), &["connections"]),
            false,
            false,
        ),
        spec(
            "mcp.connections.show",
            "mcp",
            "Read a profile MCP connection’s detailed description by ID.",
            params(json!({"id": string()}), &["id"]),
            result(json!({"connection": object()}), &["connection"]),
            false,
            false,
        ),
        spec(
            "mcp.connections.add",
            "mcp",
            "Register an MCP connection in the shared profile.",
            params(json!({"connection": object()}), &["connection"]),
            result(json!({"connection": object()}), &["connection"]),
            false,
            false,
        ),
        spec(
            "mcp.connections.edit",
            "mcp",
            "Edit a shared MCP connection by ID.",
            params(json!({"id": string(), "connection": object()}), &["id", "connection"]),
            result(json!({"connection": object()}), &["connection"]),
            false,
            false,
        ),
        spec(
            "mcp.connections.remove",
            "mcp",
            "Remove a shared MCP connection by ID.",
            params(json!({"id": string()}), &["id"]),
            result(json!({"removed": boolean()}), &["removed"]),
            false,
            false,
        ),
        spec(
            "projects.access",
            "projects",
            "Read Access rules in a folder or chat. Only the user can update the rules.",
            params(json!({"workspace": string(), "thread": int(), "access": object()}), &["workspace"]),
            result(object(), &[]),
            false,
            false,
        ),
        spec(
            "projects.mcp",
            "projects",
            "List, add, edit, remove or enable a folder or chat MCP connection.",
            params(json!({"workspace": string(), "thread": int(), "action": string(), "id": string(), "entry": object(), "enabled": boolean()}), &["workspace", "action"]),
            result(object(), &[]),
            false,
            false,
        ),
        spec(
            "projects.skills",
            "projects",
            "List, add, edit, remove or enable a folder or chat skill.",
            params(json!({"workspace": string(), "thread": int(), "action": string(), "id": string(), "entry": object(), "enabled": boolean()}), &["workspace", "action"]),
            result(object(), &[]),
            false,
            false,
        ),
        spec(
            "aliases.list",
            "aliases",
            "List the short names that agents of a project share. Set scripts_dir to true to prepare the project’s helper script directory and return its path.",
            params(json!({ "workspace": string(), "scripts_dir": boolean() }), &[]),
            result(
                json!({ "aliases": json!({ "type": "array" }), "scripts_dir": { "type": ["string", "null"] } }),
                &["aliases"],
            ),
            false,
            false,
        ),
        spec(
            "aliases.set",
            "aliases",
            "Share a short name for a path or a command text. Pass one of path or command, or suggested=true to save the chat’s latest suggestion. A suggested save can return a confirm token for replacing a different visible alias of another chat. A setup for subagents is a role, see storage.set_role. visibility is project (the default), children, or chats with a list of thread IDs. A path outside the project or its helper script directory needs approval.",
            params(
                json!({
                    "name": string(),
                    "path": string(),
                    "command": string(),
                    "suggested": boolean(),
                    "confirm": string(),
                    "visibility": string(),
                    "chats": json!({ "type": "array", "items": int() }),
                    "workspace": string()
                }),
                &["name"],
            ),
            result(json!({ "alias": object(), "status": string(), "confirm": json!({ "type": ["string", "null"] }) }), &["alias"]),
            false,
            false,
        ),
        spec(
            "aliases.remove",
            "aliases",
            "Remove one shared name by name, or all of them with all. A chat removes its own names and those of deleted chats, the user any name of the project.",
            params(
                json!({ "name": string(), "all": boolean(), "workspace": string() }),
                &[],
            ),
            result(
                json!({ "removed": boolean(), "count": int() }),
                &["removed", "count"],
            ),
            false,
            false,
        ),
        spec(
            "jobs.list",
            "jobs",
            "List the queue of heavy commands: who runs, who waits for whom, and the limits.",
            empty_params(),
            result(
                json!({ "limits": object(), "jobs": json!({ "type": "array" }) }),
                &["limits", "jobs"],
            ),
            false,
            false,
        ),
        spec(
            "jobs.run",
            "jobs",
            "Wait for the turn of a heavy command, or report on a background job. Only `af run` and `af bg` use it: the turn lasts as long as their connection.",
            params(
                json!({
                    "command": string(),
                    "folder": string(),
                    "unless_running": json!({ "type": "array", "items": string() }),
                    "inside": string(),
                    "background": boolean(),
                    "queued": boolean(),
                    "log": string(),
                    "job": int(),
                    "result": string(),
                    "tail": string()
                }),
                &[],
            ),
            result(json!({ "job": int(), "state": string() }), &["job", "state"]),
            false,
            false,
        ),
        spec(
            "jobs.limit",
            "jobs",
            "Set how many heavy commands run at once and how many threads each gets, 0 for all. The user or a chat that is not a subagent can do this.",
            params(
                json!({ "running": int(), "threads": json!({ "type": "integer", "minimum": 0 }) }),
                &[],
            ),
            result(json!({ "limits": object() }), &["limits"]),
            false,
            false,
        ),
        spec(
            "jobs.remove",
            "jobs",
            "Give up the place of a heavy command that has not started, or stop a background job.",
            params(json!({ "job": int() }), &["job"]),
            result(json!({ "removed": boolean() }), &["removed"]),
            false,
            false,
        ),
        spec(
            "storage.list",
            "storage",
            "List the roles, groups of roles, notes and docs that subagents of a project get, and the state of its .akerflux folder. by_user names the roles and groups that the user saved.",
            params(json!({ "workspace": string() }), &[]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.set_role",
            "storage",
            "Add or replace a role in the profile: its models in priority order and the standing rules of a kind of subagent. Pass setups, or connector with an optional model and effort for one model. Omit both to keep the saved list. Use empty setups to take the group's models. Changing models requires explicit chat permission or approval.",
            params(json!({ "name": string(), "connector": string(), "model": string(), "effort": string(), "setups": setups(), "rules": string(), "workspace": string() }), &["name"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.remove_role",
            "storage",
            "Remove a role of the profile that no group, category or issue uses.",
            params(json!({ "name": string(), "workspace": string() }), &["name"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.set_group",
            "storage",
            "Add or replace a group in the profile: roles that work on an issue together, text about how they do it, and models in priority order for its roles that have none. A role can be there twice. Omit setups to keep the saved models. Changing models requires explicit chat permission or approval.",
            params(json!({ "name": string(), "roles": json!({ "type": "array", "items": string() }), "setups": setups(), "text": string(), "workspace": string() }), &["name", "roles"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.remove_group",
            "storage",
            "Remove a group of the profile that no category or issue uses.",
            params(json!({ "name": string(), "workspace": string() }), &["name"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.add_note",
            "storage",
            "Add a one-line note that every new subagent of the project gets.",
            params(json!({ "text": string(), "workspace": string() }), &["text"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            false,
        ),
        spec(
            "storage.remove_note",
            "storage",
            "Remove the note of the profile that starts with text.",
            params(json!({ "text": string(), "workspace": string() }), &["text"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object(), "removed": string() }), &["roles", "groups", "by_user", "notes", "docs", "folder", "removed"]),
            false,
            false,
        ),
        spec(
            "storage.allow",
            "storage",
            "Let a project have a .akerflux folder with roles, notes, skills and docs, or stop using it.",
            params(json!({ "allowed": boolean(), "workspace": string() }), &[]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            true,
        ),
        spec(
            "storage.approve",
            "storage",
            "Approve the text of one file in the .akerflux folder by the hash that storage.list shows.",
            params(json!({ "file": string(), "hash": string(), "workspace": string() }), &["file", "hash"]),
            result(json!({ "roles": json!({ "type": "array" }), "groups": json!({ "type": "array" }), "by_user": json!({ "type": "array" }), "notes": json!({ "type": "array" }), "docs": json!({ "type": "array" }), "folder": object() }), &["roles", "groups", "by_user", "notes", "docs", "folder"]),
            false,
            true,
        ),
        spec(
            "worktrees.list",
            "worktrees",
            "List the Git worktrees that Akerflux made for subagents. check looks at them again in the background.",
            params(json!({ "check": boolean(), "workspace": string() }), &[]),
            result(json!({ "worktrees": json!({ "type": "array" }), "checking": boolean(), "cleaning": object(), "main_checkout": string() }), &["worktrees", "checking", "cleaning", "main_checkout"]),
            false,
            false,
        ),
        spec(
            "worktrees.remove",
            "worktrees",
            "Remove a worktree and its branch in the background. One with unmerged or uncommitted work needs the user, who passes its risk as accept.",
            params(json!({ "name": string(), "accept": string(), "workspace": string() }), &["name"]),
            result(json!({ "worktrees": json!({ "type": "array" }), "checking": boolean(), "cleaning": object(), "main_checkout": string() }), &["worktrees", "checking", "cleaning", "main_checkout"]),
            false,
            false,
        ),
        spec(
            "worktrees.clean",
            "worktrees",
            "Look for build folders in worktrees that are unused for some days, 14 by default. They are only listed unless remove is set.",
            params(json!({ "days": int(), "remove": boolean(), "workspace": string() }), &[]),
            result(json!({ "worktrees": json!({ "type": "array" }), "checking": boolean(), "cleaning": object(), "main_checkout": string() }), &["worktrees", "checking", "cleaning", "main_checkout"]),
            false,
            false,
        ),
        spec(
            "worktrees.protect",
            "worktrees",
            "Set whether the main checkout is read-only for agents in worktrees. It is read-only by default and only the user can make it writable.",
            params(json!({ "on": boolean(), "workspace": string() }), &["on"]),
            result(json!({ "worktrees": json!({ "type": "array" }), "checking": boolean(), "cleaning": object(), "main_checkout": string() }), &["worktrees", "checking", "cleaning", "main_checkout"]),
            false,
            false,
        ),
        spec(
            "issues.list",
            "issues",
            "List the issues of a project with their statuses, and the board: statuses in the order of the pipeline, their rules and the categories. An agent asks the user before it changes what set_by_user names. turned_off is a no from the user: do not offer issues again.",
            params(json!({ "workspace": string() }), &[]),
            result(
                json!({ "enabled": boolean(), "turned_off": boolean(), "folder": json!({ "type": ["string", "null"] }), "board": object(), "issues": json!({ "type": "array" }), "set_by_user": object() }),
                &["enabled", "turned_off", "folder", "board", "issues", "set_by_user"],
            ),
            false,
            false,
        ),
        spec(
            "issues.read",
            "issues",
            "Read one issue: the text of the user, the replies, its folder, and who works on it (see issues.executors). Links that start with files/ are in that folder, other relative ones in the project.",
            params(json!({ "issue": int(), "workspace": string() }), &["issue"]),
            result(
                json!({ "issue": object(), "text": string(), "replies": json!({ "type": "array" }), "folder": string(), "who": object() }),
                &["issue", "text", "replies", "folder", "who"],
            ),
            false,
            false,
        ),
        spec(
            "main.subscribe",
            "main",
            "Wake this chat when the local origin/main ref moves. Omit pushes known to come from this chat.",
            empty_params(),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "main.unsubscribe",
            "main",
            "Stop this chat's notices about changes to its project's origin/main.",
            empty_params(),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "main.push_receipt",
            "main",
            "Authorize the project of a local Git push, or record the authenticated caller's successful fast-forward to origin/main when after is supplied.",
            params(json!({ "workspace": string(), "before": string(), "after": string() }), &["workspace"]),
            result(json!({ "recorded": boolean() }), &["recorded"]),
            false,
            false,
        ),
        spec(
            "issues.subscribe",
            "issues",
            "Wake this chat with changes that the user or other chats make to its project issues. Changes are batched while the chat is busy, and the subscription survives a restart.",
            params(json!({}), &[]),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "issues.unsubscribe",
            "issues",
            "Stop waking this chat for project issue changes and discard pending subscription updates.",
            params(json!({}), &[]),
            result(json!({ "subscribed": boolean() }), &["subscribed"]),
            false,
            false,
        ),
        spec(
            "issues.create",
            "issues",
            "Create an issue. The first one of an agent turns the Issues tab on. Without a status it gets the first one.",
            params(
                json!({ "title": string(), "text": string(), "status": string(), "category": string(), "executors": json!({ "type": "array", "items": object() }), "workspace": string() }),
                &["title"],
            ),
            result(json!({ "issue": object() }), &["issue"]),
            false,
            false,
        ),
        spec(
            "issues.move",
            "issues",
            "Move an issue to another status or category, or give it to a chat, which can then reply in it. An empty category removes it.",
            params(
                json!({ "issue": int(), "status": string(), "category": string(), "chat": int(), "workspace": string() }),
                &["issue"],
            ),
            result(json!({ "issue": object() }), &["issue"]),
            false,
            false,
        ),
        spec(
            "issues.reply",
            "issues",
            "Reply below an issue. chat names the chat that did the work, commit the change to show. ask marks the issue as waiting for the user, another reply removes the mark.",
            params(
                json!({ "issue": int(), "text": string(), "chat": int(), "commit": string(), "ask": boolean(), "workspace": string() }),
                &["issue", "text"],
            ),
            result(json!({ "replied": boolean() }), &["replied"]),
            false,
            false,
        ),
        spec(
            "issues.executors",
            "issues",
            "Who works on an issue, or on the issues of a category: roles and groups with their setups. The first entry without when is the default, one with when is for that condition, a further one without it is for when the default cannot work. Read the conditions and decide yourself. from names the category that an issue takes them from, by_user says that the user chose them.",
            params(json!({ "issue": int(), "category": string(), "workspace": string() }), &[]),
            result(json!({ "who": object() }), &["who"]),
            false,
            false,
        ),
        spec(
            "issues.set_executors",
            "issues",
            "Set who works on an issue, or on all issues of a category without executors of their own. Each entry has the name of a role or group, and optionally when. The list replaces the old one, an empty list removes it.",
            params(
                json!({ "issue": int(), "category": string(), "executors": json!({ "type": "array", "items": object() }), "workspace": string() }),
                &["executors"],
            ),
            result(json!({ "who": object() }), &["who"]),
            false,
            false,
        ),
        spec(
            "issues.set_board",
            "issues",
            "Replace the statuses and categories. The order is the pipeline. A status has name, and optionally folded, rule and was with its earlier name. mark is the text for issues that wait for the user, or null.",
            params(json!({ "board": object(), "workspace": string() }), &["board"]),
            result(json!({ "board": object() }), &["board"]),
            false,
            false,
        ),
        spec(
            "issues.configure",
            "issues",
            "Turn the issues of a project on or off, or choose their folder in the project. An empty folder means the profile.",
            params(
                json!({ "enabled": boolean(), "folder": string(), "workspace": string() }),
                &[],
            ),
            result(
                json!({ "enabled": boolean(), "folder": json!({ "type": ["string", "null"] }) }),
                &["enabled", "folder"],
            ),
            false,
            false,
        ),
        spec(
            "issues.edit",
            "issues",
            "The user can change any issue. A chat can rename an untouched issue it created.",
            params(
                json!({ "issue": int(), "title": string(), "text": string(), "status": string(), "category": string(), "workspace": string() }),
                &["issue"],
            ),
            result(json!({ "issue": object() }), &["issue"]),
            false,
            false,
        ),
        spec(
            "issues.delete",
            "issues",
            "The user can delete any issue. A chat can delete an untouched issue it created.",
            params(json!({ "issue": int(), "workspace": string() }), &["issue"]),
            result(json!({ "removed": boolean() }), &["removed"]),
            false,
            false,
        ),
        spec(
            "scripts.list",
            "scripts",
            "List global scripts and, when given a canonical folder, scripts stored for that exact folder.",
            params(json!({ "folder": string() }), &[]),
            result(
                json!({ "scripts": json!({ "type": "array" }) }),
                &["scripts"],
            ),
            false,
            false,
        ),
        spec(
            "scripts.add",
            "scripts",
            "Add a named human-managed shell script to the global profile or one exact canonical folder. `fields` are what a run asks for, named as {id} in the command: id, name, type (text, select or checkbox), values and defaults.",
            params(
                json!({
                    "name": string(),
                    "description": string(),
                    "command": string(),
                    "run_in_terminal": boolean(),
                    "fields": json!({ "type": "array" }),
                    "scope": string(),
                    "folder": string()
                }),
                &["name", "command", "scope"],
            ),
            result(json!({ "script": object() }), &["script"]),
            false,
            false,
        ),
        spec(
            "scripts.edit",
            "scripts",
            "Edit a script by exact name and scope, optionally renaming it or moving it to another scope.",
            params(
                json!({
                    "name": string(),
                    "scope": string(),
                    "folder": string(),
                    "new_name": string(),
                    "description": string(),
                    "command": string(),
                    "run_in_terminal": boolean(),
                    "fields": json!({ "type": "array" }),
                    "new_scope": string(),
                    "new_folder": string()
                }),
                &["name"],
            ),
            result(json!({ "script": object() }), &["script"]),
            false,
            false,
        ),
        spec(
            "scripts.remove",
            "scripts",
            "Remove a script from its global or exact folder scope.",
            params(
                json!({
                    "name": string(),
                    "scope": string(),
                    "folder": string()
                }),
                &["name"],
            ),
            result(
                json!({ "removed": boolean(), "script": object() }),
                &["removed", "script"],
            ),
            false,
            false,
        ),
        spec(
            "scripts.run",
            "scripts",
            "Start the selected script in the canonical workspace. `values` gives its fields by ID. It opens the system terminal by default. Background runs return their log path. A headless host returns invalid_state.",
            params(
                json!({
                    "name": string(),
                    "scope": string(),
                    "folder": string(),
                    "workspace": string(),
                    "values": object()
                }),
                &["name"],
            ),
            result(
                json!({
                    "ran": boolean(),
                    "log": string(),
                    "script": object(),
                    "workspace": string()
                }),
                &["ran", "script", "workspace"],
            ),
            false,
            false,
        ),
    ]
}

/// Look up one operation by its stable ID.
#[must_use]
pub fn operation(id: &str) -> Option<OperationSpec> {
    operation_spec(id).cloned()
}

pub(crate) fn operation_spec(id: &str) -> Option<&'static OperationSpec> {
    static SPECS: std::sync::LazyLock<Vec<OperationSpec>> = std::sync::LazyLock::new(operations);
    SPECS.iter().find(|spec| spec.id == id)
}

/// Maps per-chat control routes and their child-chat aliases to the canonical
/// capability that an exact-scope chat approval can grant.
#[must_use]
pub fn chat_authority_capability(id: &str) -> Option<&'static str> {
    let capability = match id {
        "threads.create" | "threads.select" | "threads.read" | "threads.resolve"
        | "threads.rename" | "threads.edit" | "threads.switch" | "threads.fork"
        | "threads.delete" | "threads.send" | "threads.stop" | "threads.compact" | "queue.list"
        | "queue.edit" | "queue.remove" | "queue.send_now" | "workspace.set" | "diff.get"
        | "diff.refresh" | "session.options" | "session.configure" | "sessions.reconnect"
        | "permissions.list" | "threads.subscribe" => id,
        "subagents.create" | "subagents.team" => id,
        "subagents.read" => "threads.read",
        "subagents.send" | "subagents.edit" => "threads.send",
        "subagents.stop" => "threads.stop",
        "subagents.delete" => "threads.delete",
        "events.subscribe" => "events.subscribe",
        _ => return None,
    };
    operation(capability)
        .filter(|operation| !operation.owner_only)
        .map(|operation| operation.id)
}

/// Maps every dispatcher operation that may be requested to the stable
/// capability key used by the shared approval store. Child-chat aliases keep
/// the same canonical binding as their direct-thread equivalents.
#[must_use]
pub fn requestable_capability(id: &str) -> Option<&'static str> {
    if matches!(
        id,
        "permissions.request"
            | "permissions.requests"
            | "permissions.status"
            | "permissions.approve"
            | "permissions.deny"
            | "permissions.resolve"
            | "threads.unsubscribe"
    ) {
        return None;
    }
    chat_authority_capability(id).or_else(|| operation(id).map(|spec| spec.id))
}

/// The target and scope shape an approval binding may take. Explicit requests,
/// implicit requests, pending decisions and grant matching all check against
/// the shapes their canonical capability declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingShape {
    /// A canonical positive thread ID with scope `thread`.
    Thread,
    /// The `profile` target with scope `profile`.
    Profile,
    /// An exact normalized skill name with scope `profile`.
    Skill,
    /// A named script or script listing with scope `profile`.
    ProfileScript,
    /// A named script or script listing with an exact workspace scope.
    WorkspaceScript,
    /// A shared alias, or the alias list, with an exact project scope.
    Alias,
    /// A role, note, worktree or issue, or the list of them, with an exact project scope.
    Project,
    /// Two or more ascending thread IDs, joined by commas, with scope `team`.
    Team,
    /// A connector or caller key with scope `agent`.
    Agent,
    /// An ACP `connector:session_id` key with a lexical workspace scope.
    Session,
    /// A canonical thread ID moved to a canonical workspace scope.
    MoveThread,
    /// `profile` for an unbound credential, or the caller's own thread ID
    /// when chat-bound, with a canonical workspace scope.
    CreateInWorkspace,
}

impl BindingShape {
    /// The scope name this shape uses. Every workspace destination shares
    /// `workspace`, so callers distinguish them by capability.
    #[must_use]
    pub const fn scope_kind(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Profile | Self::Skill | Self::ProfileScript => "profile",
            Self::Agent => "agent",
            Self::Team => "team",
            Self::Session
            | Self::MoveThread
            | Self::CreateInWorkspace
            | Self::WorkspaceScript
            | Self::Alias
            | Self::Project => "workspace",
        }
    }
}

/// The shapes a requestable canonical capability accepts. An empty list means
/// the capability cannot be requested. Aliases such as `subagents.read` are
/// resolved by [`requestable_capability`] before lookup.
#[must_use]
pub fn binding_shapes(capability: &str) -> &'static [BindingShape] {
    use BindingShape::{
        Agent, Alias, CreateInWorkspace, MoveThread, Profile, ProfileScript, Project, Session, Skill,
        Team, Thread, WorkspaceScript,
    };
    match capability {
        "threads.create" => &[CreateInWorkspace],
        "projects.access" | "projects.mcp" | "projects.skills" => &[CreateInWorkspace, Thread],
        "workspace.set" => &[MoveThread],
        "sessions.resolve" => &[Session],
        "skills.list" => &[Profile],
        "skills.show" | "skills.add" | "skills.edit" | "skills.enable" | "skills.disable"
        | "skills.delete" => &[Skill],
        "scripts.list" | "scripts.add" | "scripts.edit" | "scripts.remove" => {
            &[ProfileScript, WorkspaceScript]
        }
        "scripts.run" => &[WorkspaceScript],
        "aliases.list" | "aliases.set" | "aliases.remove" => &[Alias],
        "storage.list" | "storage.set_role" | "storage.remove_role" | "storage.set_group"
        | "storage.remove_group" | "storage.add_note"
        | "storage.remove_note" | "storage.allow" | "storage.approve" | "worktrees.list"
        | "worktrees.remove" | "worktrees.clean" | "worktrees.protect" | "issues.list"
        | "issues.read" | "issues.create" | "issues.move" | "issues.reply"
        | "issues.executors" | "issues.set_executors" | "issues.set_board" | "issues.configure"
        | "issues.edit" | "issues.delete" | "issues.subscribe" | "issues.unsubscribe"
        | "limits.subscribe" | "limits.unsubscribe"
        | "main.subscribe" | "main.unsubscribe" | "main.push_receipt" => &[Project],
        "mcp.connections.list" | "mcp.connections.search" | "mcp.connections.show"
        | "mcp.connections.add" | "mcp.connections.edit" | "mcp.connections.remove" => &[Profile],
        "events.subscribe" | "permissions.list" => &[Thread, Profile],
        "subagents.create" => &[Thread, Agent],
        "subagents.team" => &[Team],
        "threads.resolve" | "threads.select" | "threads.read" | "threads.rename"
        | "threads.edit" | "threads.switch" | "threads.fork" | "threads.delete"
        | "threads.send" | "threads.stop" | "threads.compact" | "queue.list" | "queue.edit"
        | "queue.remove" | "queue.send_now" | "diff.get" | "diff.refresh" | "session.options"
        | "session.configure" | "sessions.reconnect" | "threads.subscribe" | "acp.permission" => {
            &[Thread]
        }
        "sessions.list"
        | "agents.config"
        | "agents.check"
        | "agents.install"
        | "agents.install.status"
        | "agents.install.cancel"
        | "grant.issue" => &[Agent],
        "system.version"
        | "catalog.list"
        | "host.status"
        | "host.stop"
        | "host.stop_connection"
        | "threads.list"
        | "subagents.connectors"
        | "subagents.limits"
        | "subagents.setups"
        | "subagents.list"
        | "models.list"
        | "models.refresh"
        | "sessions.state"
        | "sessions.import"
        | "agents.list"
        | "agents.catalog"
        | "preferences.get"
        | "preferences.set"
        | "events.unsubscribe"
        | "permissions.pending"
        | "permissions.audit"
        | "grant.list"
        | "grant.revoke"
        | "terminal.policy"
        | "terminal.set"
        | "jobs.list"
        | "jobs.run"
        | "jobs.limit"
        | "jobs.remove" => &[Profile],
        _ => &[],
    }
}

/// Stable group names in catalog order.
#[must_use]
pub fn groups() -> Vec<&'static str> {
    let mut groups = Vec::new();
    for operation in operations() {
        if !groups.contains(&operation.group) {
            groups.push(operation.group);
        }
    }
    groups
}

/// Non-owner operations that an owner may include in an agent terminal
/// policy. Owner-only lifecycle, approval and grant operations never appear
/// here, so a policy cannot promote its own authority.
#[must_use]
pub fn grantable_operations() -> Vec<OperationSpec> {
    operations()
        .into_iter()
        .filter(|operation| !operation.owner_only)
        .collect()
}

pub(crate) fn is_retired_operation(id: &str) -> bool {
    let id = id.trim();
    id == "plugins" || id.starts_with("plugins.")
}

/// Catalog order groups that contain at least one grantable operation.
#[must_use]
pub fn grantable_groups() -> Vec<&'static str> {
    let mut groups = Vec::new();
    for operation in grantable_operations() {
        if !groups.contains(&operation.group) {
            groups.push(operation.group);
        }
    }
    groups
}

/// Grantable operations in one group, in catalog order.
#[must_use]
pub fn grantable_group_operations(group: &str) -> Vec<OperationSpec> {
    grantable_operations()
        .into_iter()
        .filter(|operation| operation.group == group)
        .collect()
}

#[must_use]
pub fn grantable_operation(id: &str) -> Option<OperationSpec> {
    operation_spec(id).filter(|spec| !spec.owner_only).cloned()
}

pub(crate) fn in_scope_auto_allowed(operation: &str) -> bool {
    matches!(
        operation,
        "threads.list"
            | "threads.resolve"
            | "sessions.resolve"
            | "threads.read"
            | "threads.send"
            | "threads.subscribe"
            | "threads.stop"
            | "subagents.create"
            | "subagents.list"
            | "subagents.connectors"
            | "subagents.limits"
            | "subagents.setups"
            | "models.list"
            | "models.refresh"
            | "subagents.read"
            | "subagents.send"
            | "subagents.edit"
            | "subagents.stop"
            | "session.options"
            | "session.configure"
            | "permissions.list"
            | "events.subscribe"
    )
}

pub(crate) fn standing_chat_action(action: &str) -> bool {
    action != "threads.read"
        && (in_scope_auto_allowed(action) || matches!(action, "sessions.list" | "sessions.state" | "diff.get"))
}

/// Human-facing labels for the Settings policy tree.
#[must_use]
pub fn group_label(group: &str) -> &'static str {
    match group {
        "system" => "System",
        "threads" => "Chats and sessions",
        "queue" => "Queue and turns",
        "workspace" => "Workspace and diff",
        "sessions" => "Session import",
        "agents" => "Agents",
        "models" => "Model catalog",
        "skills" => "Skills",
        "session" => "Live session options",
        "preferences" => "App preferences",
        "events" => "Events",
        "permissions" => "Approvals",
        "scripts" => "Scripts",
        "issues" => "Issues",
        "limits" => "Usage limits",
        "main" => "Main branch",
        "aliases" => "Shared aliases",
        "storage" => "Project roles and notes",
        "worktrees" => "Worktrees",
        "jobs" => "Heavy commands",
        "mcp" => "MCP connections",
        "projects" => "Project settings",
        _ => "Other",
    }
}

/// The catalog response used by `catalog.list` and the CLI catalog command.
#[must_use]
pub fn catalog_json(group: Option<&str>) -> Value {
    let operations = operations()
        .into_iter()
        .filter(|operation| group.is_none_or(|group| operation.group == group))
        .map(|operation| {
            let requestable = requestable_capability(operation.id).is_some();
            json!({
                "id": operation.id,
                "group": operation.group,
                "summary": operation.summary,
                "params": operation.params,
                "result": operation.result,
                "async": operation.asynchronous,
                "owner_only": operation.owner_only,
                "requestable": requestable
            })
        })
        .collect::<Vec<_>>();
    json!({
        "version": API_VERSION,
        "protocol": PROTOCOL,
        "operations": operations,
        "groups": groups(),
        "errors": error_codes(),
        "events": {
            "method": "event",
            "framing": "jsonrpc-notification",
            "scopes": ["app", "threads", "selection", "session", "agents", "skills", "preferences", "import", "permissions", "diff", "terminal", "thread:<id>"],
            "kinds": ["changed", "resync_required", "grant_revoked"],
            "non_replayable_kinds": ["grant_revoked"],
            "replay": true,
            "resync": true,
            "sequence": "monotonic per host instance",
            "queue_bound_bytes": 524288
        },
        "capabilities": {
            "async_operations": true,
            "events": true,
            "event_replay": true,
            "event_resync": true,
            "scoped_grants": true,
            "owner_authorization": true,
            "headless_host": true,
            "error_codes": true,
            "mcp_bridge": true,
            "embedded_webview": false,
            "terminal_policy": true,
            "terminal_policy_ui": false,
            "chat_permission_presets": true,
            "independent_local_agents": cfg!(any(target_os = "linux", target_os = "macos")),
            "managed_agents": true,
            "skills": true
        }
    })
}

/// Stable machine-readable failures exposed through the catalog.
#[must_use]
pub fn error_codes() -> Vec<Value> {
    use crate::api::error::codes;
    vec![
        json!({ "code": codes::PARSE_ERROR, "machine": "parse_error", "summary": "The JSON-RPC frame is not valid JSON." }),
        json!({ "code": codes::INVALID_REQUEST, "machine": "invalid_request", "summary": "The JSON-RPC envelope is invalid." }),
        json!({ "code": codes::METHOD_NOT_FOUND, "machine": "method_not_found", "summary": "The operation ID is unknown." }),
        json!({ "code": codes::INVALID_PARAMS, "machine": "invalid_argument", "summary": "An argument, path, agent or value is invalid, including a malformed session listing ID or index; CLI exit 2." }),
        json!({ "code": codes::INTERNAL_ERROR, "machine": "internal_error", "summary": "The operation failed unexpectedly." }),
        json!({ "code": codes::PERMISSION_DENIED, "machine": "permission_denied", "summary": "The caller is not authorized for this operation." }),
        json!({ "code": codes::NOT_FOUND, "machine": "not_found", "summary": "The requested thread, entry, grant or approval does not exist; a well-formed session index absent from its current listing returns not_found (-32002, CLI exit 5)." }),
        json!({ "code": codes::CONFLICT, "machine": "conflict", "summary": "An expired, replaced, closed or foreign session listing ID returns conflict (-32003, CLI exit 5) with 'Session listing changed or expired. List sessions again.'; no selection or chat changes." }),
        json!({ "code": codes::UNSUPPORTED, "machine": "unsupported", "summary": "The adapter does not support the requested capability." }),
        json!({ "code": codes::INVALID_STATE, "machine": "invalid_state", "summary": "The application state does not allow the operation." }),
        json!({ "code": codes::RESYNC_REQUIRED, "machine": "resync_required", "summary": "The event stream fell behind and needs a full snapshot." }),
        json!({ "code": codes::STORE_ERROR, "machine": "store_error", "summary": "Persisted state could not be read or written." }),
        json!({ "code": codes::PERMISSION_REQUEST_PENDING, "machine": "permission_request_pending", "summary": "The requested exact scope is waiting for a user decision." }),
        json!({ "code": codes::PERMISSION_REQUEST_DENIED, "machine": "permission_request_denied", "summary": "The user denied this exact requester and scope binding." }),
        json!({ "code": codes::GRANT_REVOKED, "machine": "grant_revoked", "summary": "The exact-scope approval grant was revoked." }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_requestable_operation_declares_a_binding_shape() {
        for operation in operations() {
            match requestable_capability(operation.id) {
                Some(capability) => assert!(
                    !binding_shapes(capability).is_empty(),
                    "{} requests {capability} without a declared binding shape",
                    operation.id
                ),
                None => assert!(
                    matches!(
                        operation.id,
                        "permissions.request"
                            | "permissions.requests"
                            | "permissions.status"
                            | "permissions.approve"
                            | "permissions.deny"
                            | "permissions.resolve"
                            | "threads.unsubscribe"
                    ),
                    "{} is not requestable",
                    operation.id
                ),
            }
        }
    }

    #[test]
    fn aliases_share_their_canonical_binding_shape() {
        for (alias, canonical) in [
            ("subagents.read", "threads.read"),
            ("subagents.send", "threads.send"),
            ("subagents.edit", "threads.send"),
            ("subagents.stop", "threads.stop"),
            ("subagents.delete", "threads.delete"),
        ] {
            assert_eq!(requestable_capability(alias), Some(canonical));
            assert_eq!(binding_shapes(canonical), &[BindingShape::Thread]);
        }
    }

    #[test]
    fn destination_and_profile_routes_keep_their_exact_shapes() {
        assert_eq!(binding_shapes("workspace.set"), &[BindingShape::MoveThread]);
        assert_eq!(
            binding_shapes("threads.create"),
            &[BindingShape::CreateInWorkspace]
        );
        assert_eq!(binding_shapes("terminal.set"), &[BindingShape::Profile]);
        assert_eq!(binding_shapes("agents.config"), &[BindingShape::Agent]);
        assert_eq!(
            binding_shapes("events.subscribe"),
            &[BindingShape::Thread, BindingShape::Profile],
            "per-thread and profile event subscriptions are both legitimate"
        );
        assert!(binding_shapes("permissions.approve").is_empty());
        assert!(binding_shapes("not.an.operation").is_empty());
    }
}
