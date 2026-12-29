# Akerflux: the full CLI

`akerflux` exposes the typed operations of the application; every command also works as `af ...`, for example `af queue list 48`. The short forms of `af help` print compact lines and need no `--json`. For everything else:

```sh
akerflux --help
akerflux --json version     # the host is reachable; reports its instance
akerflux --json catalog     # operation IDs, groups, parameter and result schemas, `async` and `owner_only` flags
```

- Run these before acting. Use only operation IDs that appear in the catalog; do not invent command names.
- Machine output is `akerflux --json <command> [arguments]`: each stdout line is one JSON value, diagnostics go to stderr. Do not scrape human-formatted output when the JSON form is available.
- The CLI selects the host with `--profile <dir>` or `AKERFLUX_PROFILE`, falling back to the default desktop profile. An ACP launch sets both `AKERFLUX_PROFILE` and `AKERFLUX_ENDPOINT`; the CLI uses the profile directory.
- Permission, approval and connection errors: `af skill show access`.

## Reading

```sh
akerflux --json threads list
akerflux --json threads resolve 3
akerflux --json threads read 3
akerflux --json queue list 3
akerflux --json workspace diff 3
akerflux --json session options 3
akerflux --json permissions list 3
akerflux --json sessions resolve opencode SESSION_ID /absolute/workspace/path
```

- `threads list` and `threads resolve` return metadata filtered to the authenticated chat's workspace authority. `threads resolve` takes a stable thread ID and does not return transcript content.
- Session lists and state are filtered the same way, including later pages. Resolve one imported ACP session with its full identity tuple, as above. That returns metadata and never selects a chat.
- Thread and session metadata do not authorize a transcript read. `threads read` passes the separate transcript gate and returns the transcript, queue, anchors, session configuration, permission request and diff snapshot.
- Use the stable IDs and exact session tuple from visible metadata, not display titles or row positions.
- Import uses the `listing_id` and index returned by that caller's latest `sessions.list` or `sessions.state`; pass both as `akerflux sessions import INDEX --listing-id ID`. Each chat credential has a separate listing, stable across CLI connections. The owner manual picker is separate from all chat listings.

## Changing

Check the catalog for the exact ID, then call it with explicit arguments:

```sh
akerflux --json threads rename 3 "New title"
akerflux --json threads send 3 "Summarize the failing tests"
akerflux --json queue edit 3 1 "Updated queued prompt"
akerflux --json workspace set 3 /absolute/path/to/project
akerflux --json threads select 3
```

`threads send` starts a turn or appends to the queue and returns `status` and the updated thread. Mutations are durable and visible to the desktop at once. A message to a chat that is not your subagent: `af skill show peers`.

## Async work and events

When the catalog marks an operation `async`, the immediate result may only say that work started. Follow progress with a bounded poll or an event stream.

Bounded polling:

1. For ACP sessions, start one `sessions list` call, then poll `sessions state` until `loading` is false. Repeating `sessions list` for the same connector joins an active bounded scan without restarting it; use the read-only state operation to check its progress. Other work can read its current state once with `threads read`, `queue list` or `sessions state`. Keep the returned listing ID with every displayed row index. Another caller's list, refresh or import does not replace your listing.
2. Wait between checks. Do not spin in a tight loop.
3. Stop when the thread is `idle` or no longer `running`, the queue drains, the requested import appears, or the task times out.
4. Report the final state and any error from the operation result.

Event stream:

```sh
akerflux --json events watch --scope thread:3 --last-seq 0
```

Use the current `seq` and `instance` from `version`/`events.subscribe` when resuming. If a subscription returns `"resync": true`, use its `state` snapshot, discard stale assumptions and restart from the returned sequence. Run a blocking watch with a bounded timeout and close it when the task finishes.

## Chat scripts

Akerflux stores named multiline shell commands in the profile, either globally or in the mirror of one exact canonical folder. Each command requires the matching script permission. A chat may need approval for the specific target.

```sh
akerflux --json scripts list
akerflux --json scripts list --folder /absolute/canonical/workspace
akerflux --json scripts add --name build --scope global --command "cargo build"
akerflux --json scripts add --name test --scope folder --folder /abs/workspace --command "cargo test"
akerflux --json scripts edit build --command "cargo fmt"
akerflux --json scripts remove build
akerflux --json scripts run test --folder /abs/workspace
```

- Folder paths must be canonical absolute directories. Names are unique case-insensitively per scope; an ambiguous name across global and folder scope needs `--scope`.
- `scripts.run` starts the command in the canonical workspace on the host. It opens the system terminal by default. Use `--no-run-in-terminal` with `scripts add` or `scripts edit` to run a script in the background; the run result then includes the log path.
- A host without a desktop, such as a server, runs background scripts only: a script that opens a terminal fails there with `invalid_state`.

## MCP connections, project settings, profile skills

- `akerflux --json mcp list` shows the MCP connections available to this chat, `mcp show ID` describes one, and `mcp search QUERY` finds another when asked. `mcp add FILE`, `mcp edit ID FILE` and `mcp remove ID` change shared entries. Global Allow all or an explicit shared MCP permission lets a chat manage active connections and change the global switch.
- The `projects` operation group holds folder and chat configuration. `akerflux projects mcp FILE` and `akerflux projects skills FILE` read JSON parameters with an absolute `workspace`, an `action` and an optional `thread`. Inspect the catalog and list entries before editing.
- Profile skills are listed by name and description in your prompt when enabled. Expand a body only when needed: `akerflux --json skills list`, `akerflux skill show NAME`. That requires the enabled skill; disabled skills are hidden.

## This skill

`akerflux skill show` and `akerflux skill show PART` remain available offline. Install the skill into a project so that OpenCode or Codex can discover it:

```sh
akerflux skill install /path/to/project
```

This writes `/path/to/project/.agents/skills/akerflux/SKILL.md`; both discover project skills under `.agents/skills`. The parts stay in the program and come from `skill show PART`. Re-run with `--force` to refresh an existing copy.
