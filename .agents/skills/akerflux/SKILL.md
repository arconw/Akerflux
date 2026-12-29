---
name: akerflux
description: Operate a running Akerflux desktop or headless host through the akerflux CLI. Use when a task needs Akerflux threads, transcripts, queues, workspace diffs, adapter sessions, agents, MCP connections, chat scripts, heavy or background commands, shared aliases, issues, or scoped change events, especially when AKERFLUX_GRANT is present or the project contains .agents/skills/akerflux. Discover operation IDs from the live catalog instead of guessing them.
---

# Akerflux

Akerflux exposes its typed application operations through the `akerflux` CLI.
Agents that Akerflux started have it as `af`, a command with short forms for
daily work. If the shell does not find `af`, use `"$AKERFLUX_CLI"` instead.
When explicitly asked to use subagents, run `af skill show subagents` before creating any.
When the user gives you, a chat that is not a subagent, more than two tasks and `af issue` says that issues were never used here, ask once whether to keep the tasks as issues in a tab on the right: after a yes use `af issue new` (see `af help`), after a no run `af issue off` and never offer it again in this project.
An ACP-launched agent receives a scoped terminal grant in the environment.
Use that inherited authority; never try to become the owner.

When referring to workspace code in a chat reply, use a Markdown link such as
`[src/main.rs:42](/absolute/workspace/path/src/main.rs:42)`. Akerflux opens
File Diff and highlights that one-based line. For paths containing spaces, use
angle brackets around the destination, as in
`[notes.md:7](</workspace/Project Notes/notes.md:7>)`.

To send a screenshot or document, link to the actual absolute file in the
chat's workspace on the server. Keep it available for the user to click.

- `[Screenshot](akerflux-file:/work/view.png)` adds a thumbnail above your
  reply. A plain image path such as `[Screenshot](/work/view.png)` also works.
- `[Report](<akerflux-file:/work/test report.pdf>)` adds a file card.
  Clicking the card or link opens the preview. Text can be read there.
  For supported files, **Open in system app** opens a copy on the user's
  computer. Scripts and programs cannot be launched.
- For development, use `[Review](akerflux-diff:/work/view.png)` to open
  File Diff without a card. You can give both links to the same file.

Use `akerflux --json mcp list` for MCP connections available to this chat.
Use `akerflux --json mcp show ID` for a detailed description, or
`akerflux --json mcp search QUERY` when asked to find another connection.
Use `mcp add FILE`, `mcp edit ID FILE` and `mcp remove ID` for shared entries.
Global Allow all or an explicit shared MCP permission lets a chat manage active
connections and change the global switch.

Use the `projects` operation group for folder and chat configuration. The
`akerflux projects mcp FILE` and `akerflux projects skills FILE` commands
read JSON parameters with an absolute `workspace`, an `action` and an
optional `thread`. Inspect the catalog and list entries before editing.

## Short commands

`af help` lists them. They print compact lines, so no `--json`, script or
`head` is needed to find an ID or a state.

```sh
af new codex "Reviewer" --model MODEL --effort high "Review the last commit"
af models codex             # model IDs with their efforts, from the catalog
af ls                       # id, state, connector, model, effort, title
af send 48 "Fix the second point too"
af send 48 -f brief.md      # or - to read standard input
af read 48                  # the last reply
af read 48 --list           # the last 20 messages; af read 48 345 shows one
af wait 48 49
af rm 48 49
```

`af send` writes to any chat you may write to, not only to subagents. Every
command below also works as `af ...`, for example `af queue list 48`.

Write to a chat or session that runs in Akerflux only with `af send`. Some
agents have tools of their own that list or message other sessions on the
machine directly; such a message bypasses Akerflux, so the user never sees it
there. Do not use them for chats in Akerflux.

## Save what you would repeat

Do this on your own initiative, as part of the task. When you type a long path or
command for the second time, or had to work out how something is done here, save
it before you go on, so that neither you nor the next agent does it again:

- A path or a command: an [alias](#shared-aliases).
- Several steps, or a command with logic: a script where the project keeps its
  scripts, with an alias to it. Look for one that you can extend first. Name a
  new file in your reply. If the project has no place for scripts, ask before you
  start one.
- A fact that every agent here needs, such as a flaky test or a build setting:
  offer the user a line for the instructions of the project, such as `AGENTS.md`.
  Do not edit those unasked.
- As a subagent, put such a fact into your final reply. Your parent can save it
  for the next ones.

Run a command before you save it. Leave out what only this task needs and what
the project already documents. Correct or remove what turns out to be wrong.

## Heavy commands take turns

Parallel builds and test suites exhaust the memory and make tests flaky. All
agents of the host share one queue, which only works when every agent uses it.
Start every build, test suite or other heavy command with
`af run COMMAND [ARGUMENT...]`: it waits for its turn and then runs the command
in your shell, with its output and exit code.

- Leave out options like `-j`: they override the limit of threads.
- Exit code 75 means that the command has not started. The place is kept. End
  the turn or do other work: an update tells the chat when it is its turn, and
  then the same command has to be run again within 2 minutes.
- `af jobs` shows who runs and who waits for whom. `af jobs rm ID` gives up a
  place of yours.
- `af run --unless-running PROGRAM COMMAND` also waits until no program of that
  name runs, for example to install a program only while it is closed. The name
  is checked just before the start.
- A command may start other commands with `af run`: they use the same turn. Do
  not wait for another chat inside a job, because that chat may need the turn.

## Background jobs

`af bg COMMAND` runs any long command in the background, `af run --bg COMMAND`
a heavy one when it is its turn. Both name a log file and return at once.

- End the turn after that. Do not wait or poll. `[Akerflux] Background job
  finished` brings the exit code and the last lines of the log, and wakes the
  chat. A busy chat gets it after its turn.
- `af jobs rm ID` stops a job. Stop ends all jobs of a chat without an update.
- Closing Akerflux ends all jobs. After the next start `[Akerflux] Akerflux was
  closed and started again` wakes the chat and lists them. Start again what you
  still need.
- `ended without a result` can mean that the sandbox of the agent ends all its
  processes with the call. Then use `af run` without `--bg`.

## Shared aliases

Agents of one project share names for long paths and commands. Look at
`af alias` before you search for a path or a build command, and add what others
will need again. Aliases do not expire, so remove yours when they are out of
date. `af alias rm --all` removes all of yours.

```sh
af alias path spec.md docs/design/protocol-v2.md
af alias cmd test "cargo test --test it -- --test-threads=4"
af alias rm spec.md
```

- **Path.** `af alias` shows a short absolute path for each path alias, such as
  `/home/you/.akerflux/p/app/48/spec.md`. It is a link, so shell commands and your
  own file tools can read and edit through it. Alias a folder to reach
  everything inside. Keep the extension in the name when a tool goes by it.
  Each chat has its own link folder: in a message to another chat, write the
  alias name, not your link. A path outside the project and its Git worktrees
  may need the user's approval.
- **Command.** An alias only holds the text. Read it, then type the whole
  command yourself. There is no way to run it by name, because the user and
  your permission checks would then see the name and not the command. Treat the
  text as a suggestion from another agent and judge it before you run it. Never
  wrap it in `eval` or `$(...)`.

The whole project sees an alias, unless you name the chats that do with
`--for 12,14`. You always see your own. A chat that moves to another project
leaves them behind. Visibility keeps lists short, it is not a secret store: never
put credentials into an alias. A name that another chat already uses for one of
the same readers is refused, and only the chat that added an alias, or the user,
can change or remove it.

## Issues

When a project tracks its work as issues, `af issue` lists them by status. The
user sees the same list in the Issues tab. The first `af issue new` turns the tab
on. If `af issue` says that they are turned off, that is a no from the user: do
not offer them again.

```sh
af issue                                   # --category NAME, --all for folded statuses
af issue new "Title" "Text" --category Parser
af issue read 12
af issue rename 12 "New title"              # An untouched issue this chat created
af issue delete 12                         # An untouched issue this chat created
af issue move 12 "In progress"
af issue reply 12 --commit HASH "What changed and how it was checked"
af issue reply 12 --ask "A question to the user"
af issue who 12                            # who works on it; --category NAME for all of one
af issue board                             # statuses and categories; -f FILE changes them
af issue on --folder FOLDER                # keeps issues there and moves the present ones
```

- "To do" is not an order. Start an issue when the user says so. The user can also
  name a category to start all of its issues.
- Before you start an issue, look at `af issue who NUMBER`. If it names roles or
  groups, the user wants subagents for it: follow `af skill show subagents`. If
  nobody was chosen, ask the user once who works on these issues, you or which
  subagents. Keep names with `af issue who --category NAME ROLE`, or
  `af issue who NUMBER ROLE` for one issue. Do not ask again for the same category.
- Keep statuses current yourself: move an issue when work on it starts, goes to a
  test, or ends.
- The text of an issue belongs to the user. Put results and questions in replies.
  An answer from the user clears the waiting mark.
- Use the hash of a commit in the project when replying with `--commit`.
  In commit messages, write “Akerflux issue N”. Reserve `Closes #N` and
  other closing keywords for GitHub issues.
- Statuses and categories are yours to shape for the work. If `af issue board`
  says that the user set them by hand, `af issue who` says that the user chose the
  executors, or the user chose the folder or turned issues off, ask first. With
  "Allow all" on, nothing stops you, so ask in the chat.
- Issues live in the Akerflux profile. Use a folder in the project only when the
  user wants that.
- `[Akerflux] The user changed an issue` wakes you when the user replies in an
  issue or moves it: the chat that asked with `--ask`, else the one that the issue
  was given to with `--chat`, else the last one that wrote in it. The lines after
  `>` are the words of the user. Do what they ask, or what the rule of the new
  status says, and reply in the issue. A move needs no answer by itself.
- A subagent reads all issues and replies in the ones it was given, but cannot
  create or move them.

## Start with discovery

An operation-wide terminal grant or profile allow names commands; it does not
bind an unbound credential to a chat, workspace or target. An unbound credential
therefore receives a successful empty filtered result from thread and session
lists, even when the command is allowed. The empty list means the authorized
set has no visible rows; it is not a permission denial.

Run these before acting:

```sh
akerflux --help
akerflux --json version
akerflux --json catalog
```

`version` proves the host is reachable and reports its instance. `catalog`
returns the exact operation IDs, groups, parameter schemas, result schemas,
`async` flags and `owner_only` flags. Use only IDs that appear there; do not
invent command names.

The CLI selects the host with `--profile <dir>` or `AKERFLUX_PROFILE`, falling
back to the default desktop profile. An ACP launch sets both
`AKERFLUX_PROFILE` and `AKERFLUX_ENDPOINT`; the CLI uses the profile directory.
Machine output always uses:

```sh
akerflux --json <command> [arguments]
```

With `--json`, each stdout line is one JSON value. Diagnostics go to stderr.
Do not scrape human-formatted output when the JSON form is available.

## Authority

- Keep `AKERFLUX_GRANT` private. Do not print it, write it to files or pass it
  to unrelated processes.
- Never pass `--owner`, read `owner.token`, or start a competing host.
- Grant issuance, approval resolution and MCP policy require
  the owner. If one is requestable, approval records
  permission but does not let you execute it; the owner must run it separately.
- `permissions.approve`, `permissions.deny` and `permissions.resolve` are
  owner decisions and cannot be requested.
- ACP-launched MCP inherits the same authenticated chat identity as the CLI.
  MCP uses an inherited grant regardless of caller marker and fails closed if
  the grant is missing. Never try another route to get broader authority.
- Akerflux chat Permissions apply to CLI and MCP calls. An independent local
  agent uses its local profile's agent access.
- The desktop chat controls the adapter's own mode, reasoning, permissions and
  sandbox. This CLI authority covers only Akerflux application operations.

## Common read workflow

```sh
akerflux --json threads list
akerflux --json threads resolve 3
akerflux --json threads read 3
akerflux --json queue list 3
akerflux --json workspace diff 3
akerflux --json session options 3
akerflux --json permissions list 3
```

Profile skills are listed by name and description in your prompt when enabled.
Expand a body only when needed:

```sh
akerflux --json skills list
akerflux skill show NAME
```

`skill show NAME` requires the enabled skill; disabled skills are hidden.
`akerflux skill show` and `akerflux skill show subagents` remain available
offline.

`threads list` and `threads resolve` return metadata filtered to the
authenticated chat's workspace authority. `threads resolve` takes a stable
thread ID and does not return transcript content. Session lists and state are
filtered the same way, including later pages; resolve one imported ACP session
with its full identity tuple:

```sh
akerflux --json sessions resolve opencode SESSION_ID /absolute/workspace/path
```

Resolving an ACP session returns metadata and never selects a chat. Import uses
the `listing_id` and index returned by that caller's latest `sessions.list` or
`sessions.state`; pass both as `akerflux sessions import INDEX --listing-id ID`.
Each chat credential has a separate listing, stable across CLI connections. The
owner manual picker is separate from all chat listings. A thread or session lookup outside the chat's
authority returns `permission_request_pending` before checking whether the
target exists. Thread and session metadata do not authorize a transcript read;
`threads read` passes the separate transcript gate and returns the transcript,
queue, anchors, session configuration, permission request and diff snapshot.
Use the stable IDs and exact session tuple from visible metadata, not display
titles or row positions.

## Permitted mutation workflow

Check the catalog for the exact ID, then call it with explicit arguments:

```sh
akerflux --json threads rename 3 "New title"
akerflux --json threads send 3 "Summarize the failing tests"
akerflux --json queue edit 3 1 "Updated queued prompt"
akerflux --json workspace set 3 /absolute/path/to/project
akerflux --json threads select 3
```

`threads send` starts a turn or appends to the queue and returns `status` and
the updated thread. Mutations are durable and visible to the desktop at once.

For an addressed peer message, use the same command with the recipient's
authorized thread ID:

```sh
akerflux --json threads send THREAD_ID "Please review the failing test"
```

The host checks workspace authority and the exact `threads.send` target. A
pending request stores no text and enqueues nothing; wait for the owner, then
retry the command explicitly. An accepted peer result contains `status`
(`started` or `queued`), `queue_entry`, `peer_message_id`, and only
`thread.id`. It grants no transcript access. Read the outgoing receipt through
your own authorized `threads read`; the recipient transcript stays behind its
separate read gate. Busy recipients receive the message in FIFO order. Add `--replace` after the
text to drop your own messages still queued there; `replaced` lists them. Stop
drops undelivered peer entries and preserves the existing user-message
handoff; deletion drops remaining entries. Receipts settle as delivered or
dropped, and host notices are transcript records that never start turns.

The owner may set a sender connector's `peer_send` mode with
`akerflux --json --owner agents config CONNECTOR_ID --peer-send default|approval|deny`.
An exact grant wins. `default` uses workspace authority and chat rules,
`approval` requests each uncovered send, and `deny` returns a
rule-naming error. A per-pair burst is limited to five accepted sends in 60
seconds; loop or stopped-recipient rejections include a reason and create no
receipt. A direct owned-child `subagents send` remains explicit delegation;
peer messages never auto-forward a child reply.

When asked to follow a peer's work, use `af threads subscribe ID`.
The target must be a different chat of the same rank. Workspace authority and
the capability policy apply, with exact approval outside the standing rules.
`[Akerflux] Peer update` names the source and completed turn. Reading the result
transcript uses its own `threads.read` permission. A busy chat receives a grouped
update when it is idle. Stop pauses delivery, and processing an update does not
produce another peer update. Use `af threads unsubscribe ID`
to stop updates. Deletion or loss of authority ends the subscription, and a
host restart clears subscriptions.

## Async work and events

When the catalog marks an operation `async`, the immediate result may only say
that work started. Follow progress with a bounded poll or an event stream.

Bounded polling:

1. For ACP sessions, start one `sessions list` call, then poll `sessions
   state` until `loading` is false. Repeating `sessions list` for the same
   connector joins an active bounded scan without restarting it; use the
   read-only state operation to check its progress. Other work can read its
   current state once with `threads read`, `queue list` or `sessions state`.
   Keep the returned listing ID with every displayed row index. Another
   caller's list, refresh or import does not replace your listing.
2. Wait between checks. Do not spin in a tight loop.
3. Stop when the thread is `idle` or no longer `running`, the queue drains, the
   requested import appears, or the task times out.
4. Report the final state and any error from the operation result.

Event stream:

```sh
akerflux --json events watch --scope thread:3 --last-seq 0
```

Use the current `seq` and `instance` from `version`/`events.subscribe` when
resuming. If a subscription returns `"resync": true`, use its `state` snapshot,
discard stale assumptions and restart from the returned sequence. Run a
blocking watch with a bounded timeout and close it when the task finishes.

## Chat scripts

Akerflux stores named multiline shell commands in global profile scope or an
exact canonical folder scope. Each command requires the matching script
permission. A chat may need approval for the specific target:

```sh
akerflux --json scripts list
akerflux --json scripts list --folder /absolute/canonical/workspace
akerflux --json scripts add --name build --scope global --command "cargo build"
akerflux --json scripts add --name test --scope folder --folder /abs/workspace --command "cargo test"
akerflux --json scripts edit build --command "cargo fmt"
akerflux --json scripts remove build
akerflux --json scripts run test --folder /abs/workspace
```

Folder paths must be canonical absolute directories. Names are unique
case-insensitively per scope; an ambiguous name across global and folder scope
needs `--scope`. `scripts.run` starts the command in the canonical workspace
through the desktop host. It opens the system terminal by default. Use
`--no-run-in-terminal` with `scripts add` or `scripts edit` to run a script in
the background. The run result includes the log path. A headless host returns
`invalid_state` for script runs.

## Permission and failure handling

For an unbound terminal credential, an explicit threads.read, threads.resolve
or sessions.resolve allow still requires exact target approval. The request is
bound to the authenticated credential and has owning_thread: null; approval
does not reveal other rows or replace the separate transcript gate. After the
owner decides, retry the same exact target. The same authority filter applies
to list results, targeted metadata resolution and event resync snapshots.

Global import agent, revision and seq fields are synchronization metadata and
do not grant row access. Visible summaries may include message counts and
active_turn; transcript and other protected content remain behind their
separate gates.

When importing, submit the exact `listing_id` and index together. The ID is
generation-bound; if the listing was replaced, closed, expired, or belongs to
another caller, retry listing and polling, then use the new ID. The CLI reports
that case as `conflict` (-32003, exit 5) with `Session listing changed or
expired. List sessions again.` and does not change selection or chats. A
well-formed index absent from the current view is `not_found` (-32002, exit 5);
malformed ID or index arguments are `invalid_argument` (-32602, exit 2).

An approved session lookup is bound durably in `approvals.json` to the exact
connector, session ID, canonical workspace and metadata row observed at the
owner's decision. Other callers' listing activity does not affect that binding.
A missing or unresolvable selector returns `not_found` without invalidating a
resolved grant; a verified retarget invalidates it and needs a fresh approval.

For any requestable capability, an operation requiring approval returns
`permission_request_pending` with a `request_id` and no protected result. Wait
for the owner to decide, then retry the same operation. A matching approval
grant allows that exact capability, target and scope unless a chat rule blocks
it. An approved owner-only operation still returns `permission_denied`
with a message that the owner must execute it separately.

Use `akerflux --json permissions requests` to list requests for this chat and
`akerflux --json permissions status REQUEST_ID` to inspect a known request. An
implicit retry after denial returns `permission_request_denied`; after
revocation it returns `grant_revoked`. These outcomes are final unless an
explicit `permissions request` reopens the denied or revoked binding with a
new request ID:

```sh
akerflux --json permissions request --capability threads.read --target 3 --scope thread --reason "Read thread 3"
```

MCP policy controls tool discovery only. A supported operation called
directly through MCP still reaches the host evaluator and may return
`permission_request_pending`; `mcp policy` shows the resolved exposed tools.
Import-listing events and resync state are filtered to the authenticated
caller, just like list and state responses.
The catalog reports which operations are requestable and owner-only.

Stable failures look like:

```json
{"error":{"code":"permission_denied","message":"permission denied"}}
```

Exit status `4` covers permission denials and approval requests. Exit `2` is an
argument or usage error, `3` is a host startup or transport failure, and `5` is an
operation failure. A missing standing grant is generic; explicit configured
policy denials name the rule. Report the decision and wait for the owner. Do
not retry with owner credentials.

Exit `3` is a host startup or transport failure, not an authorization result. It
covers a failed initial connection or an interrupted event stream. The socket
codes below describe the initial connection:

- `host_unavailable`: the selected socket is missing or refused. Check the
  selected profile and host, then ask the operator to check them.
- `host_access_denied`: the operating system denied access to the endpoint
  (for example `os error 13`). The host may still be running. Report the
  endpoint and the OS error to the operator, and stay in your current
  authorization context.
- `host_connection_failed`: any other initial connection failure. Report the
  endpoint and the OS error to the operator.

Exit `3` alone does not establish that the host is stopped. Locally generated
connection and stream-read failures carry no `rpc_code`. `permission_denied` with
exit `4` can come from a local guard that rejects `--owner` before any
connection, a credential failure while reading the owner token, or a host
authorization decision. A permission denial
alone does not show whether the command reached the host. Never pass `--owner`,
read `owner.token`, start a host or change socket permissions to work around a
transport failure, and never retry with owner authority. Do not start a host
yourself from an agent context.

## Installing this skill

Install the bundled skill into a project so OpenCode or Codex can discover it:

```sh
akerflux skill install /path/to/project
```

This writes `/path/to/project/.agents/skills/akerflux/SKILL.md`. Both OpenCode
and Codex discover project skills under `.agents/skills`. Re-run with `--force`
to refresh an existing copy. `akerflux skill show` prints the bundled content.
