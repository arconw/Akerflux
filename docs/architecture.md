# Akerflux architecture

Akerflux is a native Slint client for local Agent Client Protocol (ACP) adapters. Start with ACP v1 over stdio, which OpenCode supports. Discover optional features from each live adapter. Keep protocol extensions behind the ACP boundary.

```mermaid
flowchart LR
    Slint[Slint views] <-->|actions and view models| UI[ui bridge]
    UI <-->|commands and events| App[app controller]
    App <--> Chat[chat state and turn queue]
    App <--> Sessions[session lifecycle and handoff]
    App <--> Store[(thread and settings store)]
    App <--> Diff[workspace diff snapshots]
    UI <--> Git[Git panel jobs]
    Sessions <--> ACP[ACP client and stdio transport]
    ACP <--> CLIs[OpenCode, Codex, Claude Code, Antigravity]
```

| Building block | Ownership |
| --- | --- |
| `src/main.rs`, `src/ui/`, `ui/` | The composition root, Slint bindings, view model conversion, and dialogs. Slint indices are resolved to stable IDs before jobs start. |
| `src/domain/` | Plain Rust IDs, threads, session segments, completed turn anchors, messages, queues, and state transitions. No Slint or wire types. |
| `src/app/` | Composes chat, session lifecycle, settings and diff workflows. Owns runtime jobs and maps ACP events to domain actions. UI updates stay on the Slint thread. |
| `src/acp/` | Owns process lifecycle, JSON-RPC I/O and request correlation, typed ACP capabilities and events, optional protocol features, and responses to client requests. |
| `src/agents.rs` | Stable agent IDs and process launch configuration. PATH discovery, well-known install directories, explicit commands, arguments and environment overrides. |
| `src/shell_env.rs` | One-time login-shell PATH import for desktop and host launches. |
| `src/markdown.rs` | CommonMark block parsing and normalization for styled chat paragraphs, headings, tables, quotes, lists and code blocks. |
| `src/managed/` | Pinned ACP distribution catalog, bounded verified downloads, staged installation, rollback and persisted managed selection. |
| `src/skills.rs`, `src/ui/skills.rs` | Profile-owned validated skills, Settings editing, API/CLI CRUD and enabled-only agent metadata; bodies expand explicitly through `skills.show` / `skill show NAME`. |
| `src/voice/`, `src/ui/voice.rs` | Voice provider settings, pinned GGML model downloads, microphone capture, local and API transcription workers, and the composer microphone. |
| `src/store/` | Versioned local application state, atomic writes and restoration. ACP session IDs are scoped to agent identity and workspace. |
| `src/git_diff.rs` | Read-only Git status and diff projection for an explicit workspace. |
| `src/git_panel.rs`, `src/ui/git_panel.rs` | Repository status, history and explicit desktop Git actions. Workers keep Git I/O off the UI thread, and the bridge scopes results to the selected workspace. |
| `src/ui_scale.rs` | Platform window scaling. The settings store owns the persisted scale value. |
| `src/project_storage.rs`, `src/cli/project.rs` | [Roles, notes and the `.akerflux` folder](project-storage.md) of a project. |
| `src/worktrees.rs`, `src/main_checkout.rs`, `src/app/controller/worktrees.rs` | [Git worktrees of subagents](worktrees.md), their cleanup and the read-only main checkout. |
| `src/issues.rs`, `src/ui/issues.rs`, `ui/issues.slint` | [Issues](issues.md) of a project: files, the tab and its dialog. |
| `src/skill_parts.rs`, `.agents/skills/akerflux` | [The agent skill in parts](agent-skill.md): what `skill show` prints, and which commands wait until their chat has read a part. |
| `src/aliases.rs`, `src/cli/short.rs` | [Shared project aliases](aliases.md) and the short `af` commands of agents. |
| `src/model_catalog.rs`, `src/cli/models.rs`, `src/api/server/models.rs` | The [model catalog](model-catalog.md) of the enabled connectors, and the models of a role in priority order for `af new ROLE`. |
| `src/limits.rs` | [Usage limits](usage-limits.md) that connectors report, read on request for the Agent tab (`src/ui/usage_limits.rs`) and the parent of their chats. |
| `src/jobs.rs`, `src/cli/jobs.rs`, `src/cli/jobs/` | [Heavy commands and background jobs](jobs.md): the host hands out turns and wakes chats, `af run` and `af bg` run the commands. |
| `src/host.rs`, `src/link.rs`, `src/desktop_sync.rs`, `src/app/controller/remote.rs`, `src/api/server/desktop.rs`, `src/ui/tray.rs`, `src/ui/server_window.rs`, `src/server_install.rs` | [Server mode](server-mode.md) (experiment): the server with its tray and keep-awake, windows as replica clients over the socket or SSH, install and update of a server. |
| `src/scripts.rs`, `src/ui/scripts.rs`, `ui/scripts.slint` | Versioned global and exact-folder script stores, and chat Manage/Run surfaces. `src/system_terminal.rs` launches the desktop default. `src/script_runs.rs` owns background processes and logs. |

Module boundaries follow responsibility. Keep leaf helpers in their owning block and compose use cases in the controller.

## Thread and turn lifecycle

A thread owns its display title, workspace, transcript, queue and session segments. A segment binds one adapter to an optional opaque ACP session ID and has its own lifecycle generation. Keep completed turns as branch anchors. Route new events by connection, session and turn identity, including replay that arrives before load completes. Persist user messages, agent transcript and pending work. Restore interrupted turns as interrupted and leave pending work under user control. Adapters may also work between prompts: ticketless transcript updates open an agent-initiated turn that completes after four seconds of silence.

A workspace is fixed after the first session except when its folder disappears. The controller then refuses to spawn the adapter, asks for a replacement folder and retries `session/load` or `session/resume` from the new cwd. The cached transcript stays available. Import uses the same relocation step before loading a listed session. If an adapter cannot reopen a bound session from another folder, the failure names that limit instead of showing a transport error.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running: send
    Running --> Running: queue append, edit, or cancel
    Running --> Cancelling: stop or send now
    Running --> Idle: prompt ends
    Cancelling --> Idle: prompt ends or connection closes
    Idle --> Running: dispatch eligible queued entry
```

Queue dispatch uses one prompt at a time per session. A pending approval is associated with its session, and cancellation resolves or clears it. Send now cancels the active prompt, waits for completion and starts the chosen entry. A failed or disconnected turn and startup recovery pause the queue and leave pending work recoverable.

When a tool call ends, the queued messages of the user and of agents are steered into the running turn (`steer_run.rs`); reports only with a question or a failure, at once. An agent's message ends with a line that names its sender, and counts in the hop limit of the turn. Each is requested after the adapter took the one before, so the order holds; a refusal, a failure or the end of the turn leaves the rest queued. The message a window edits and those after it are held by the controller of the server, until the edit or the window ends. Ctrl+Enter cancels the turn and starts one prompt from all of the user's messages, each a message of its own in the transcript.

Queue entries are either user messages or host notices (`host`, e.g. subagent updates). Stop (`Thread::stop`) works like interrupting a CLI agent:

- On a running user thread with a queued user message, the first such message is sent once the cancel resolves (the `pending_send_now` path).
- Otherwise dispatch pauses (`dispatch_paused`). Host notices are never delivered by a stop, because they would restart a turn the user just stopped.
- A child thread's queue holds parent prompts, so a stop always pauses it until the parent sends again.
- A repeat Stop while cancelling is a no-op that preserves the queue, pending intent, and dispatch state. It never sends a duplicate cancel.

A connected adapter with its agent CLI and MCP servers holds hundreds of
megabytes, so it is stopped after ten minutes without use. The next prompt
reopens the same ACP session. Each segment stores the settings it last used,
and every reopened session, also after a restart, gets them back. The adapter is
kept while a turn, queued prompt or permission request is pending, when it
cannot reopen sessions, and while its process tree has a shell or a process
started after the session setup. On Windows the tree is not read and adapters
are kept.

## Subagents

A child thread carries `Subagent { parent, model, effort, stopped_by }`. `stopped_by: agent | user` records who cancelled its last turn, separately from lifecycle status. Legacy `parent` attribution is read as `agent`; legacy `stopped` lock values are ignored. The child keeps its session, transcript, and queue, and the attribution clears when the next turn starts. A parent chat can stop an in-scope subchat; `subagents.stop --all` targets its direct running children. Agent stops record `agent`; a user stop records `user` and notifies the owner to await instructions.

Stopping a parent cancels only its current turn. Its children keep running, and their coalesced host notices stay in the parent's paused queue until an explicit send resumes dispatch. An agent stop does not notify the owner that issued it. `subagents wait` blocks inside the parent's turn instead and returns as soon as the child stops.

`controller/child_updates.rs` decides when the parent hears about a finished child turn. It looks at the child's processes on another thread, so an update comes a moment after the turn.

```mermaid
flowchart TD
    E[Turn completed] --> J{Background job and no question?}
    J -- no --> R{Reply?}
    J -- yes --> W[Hold until the job wakes the child]
    W -- next turn ends --> J
    W -- job ran 30 min --> D
    R -- yes --> D[Update the parent]
    R -- no --> P{Processes running?}
    P -- no --> D
    P -- yes --> H[Hold]
    H -- next turn ends --> J
    H -- processes ended, 30 s idle --> D
    H -- 10 min --> D
```

A turn that the adapter started itself ends after a few seconds of silence, so a silent one also waits out the 30 seconds without any process. Held updates are not saved: a restart ends the turns and processes they are about, and [wakes the child](jobs.md#after-a-restart).

The same module tells the parent about a running child that may be stalled. The last event of the child's adapter counts as its last sign of life. A child that waits for an approval is left out.

`waiting_for_decision` is not stored. `Thread::open_question` reads it from the transcript: the last completed turn of an idle child ended with a question, with nothing below it but a list. Every child learns this rule with its first message.

`controller/child_git.rs` adds the Git facts. It notes the heads of all worktrees when a turn begins and compares them when the turn ends, both on other threads. An update waits at most ten seconds for them. A parent that may not read the child gets none, because commit titles and file names are the child's words.

Stop and delete also end the processes a subagent started (`controller/child_processes.rs`). Every adapter gets an `AKERFLUX_CHAT` environment marker, unique per host run and chat, that its commands inherit.

```mermaid
flowchart LR
    S[Stop or delete] --> F[Find work: under the adapter after its first tool call, or marked elsewhere]
    F --> T[SIGTERM]
    T -->|2 s| K[SIGKILL what is left]
    K -->|still running| N[Notice in the chat and update to the parent]
    S --> C[Turn settles] --> F
```

The adapter, its agent CLI and MCP servers started before the first tool call stay. Only Linux exposes the marker, so on macOS a command that detached from the adapter is not found. Processes of an earlier host run are not found either.

## Chat order and moves

`ChatState::threads` is the custom sidebar order, so a deleted chat leaves no entry behind. Chats are stored from the top down and the subagents of one parent from the bottom up, because new threads go to the front. Sorting by name or date only changes the view. A store from before Custom that used the old default sort switches to Custom and starts from its date order.

`Controller::plan_move` checks a drop and `move_thread` carries it out (`controller/arrange.rs`):

```mermaid
flowchart TD
    drop[Drop] --> parent{New parent?}
    parent -- "chat has subagents, parent is full or agent-created" --> refused[Refused, nothing changes]
    parent -- yes --> link[Set or clear the subagent link, keep the session]
    parent -- no --> project
    link --> project{New project?}
    project -- "running or queued work" --> refused
    project -- yes --> session[New workspace, new session, transcript handoff]
    project -- no --> place[Store the new place]
    session --> place
```

- A subagent dropped at the top level becomes a user-created chat. A chat dropped under another one becomes a real subagent of it, with everything that means for reading, stopping and completion updates.
- A new parent link is reported to the old and the new parent as a subagent update (`notify_parents_moved`): it wakes an idle parent, follows the turn of a busy one and waits in a paused queue. Neither update names the other parent, which can be outside the reader's authority.
- An ACP session is tied to its folder, so another project always means a new session. It keeps the model and mode, and gets the transcript with the next prompt through the same handoff as a CLI change. Subagents move with their parent.

## Peer send

Chat callers send through `threads.send`; the host applies #17 workspace authority and the exact `threads.send` approval before it looks up or queues the recipient. A pending attempt stores no message text, and approval grants send authority only, never transcript access. Accepted messages keep host-snapshotted origin and a sender receipt; a busy recipient gets the message from its FIFO queue into the running turn when a tool call ends, or as a later prompt with `after_turn`, while Stop and delete settle queued receipts as dropped and add transcript-only notices that never schedule turns.

```mermaid
sequenceDiagram
    participant A as Sender chat
    participant H as Host authority and queue
    participant O as Owner
    participant B as Recipient chat
    A->>H: threads.send(thread, text)
    alt Exact grant or in-scope policy allows
        H->>B: Start or queue peer prompt
        H-->>A: started/queued receipt
    else Approval required
        H-->>A: permission_request_pending(request_id)
        O->>H: approve exact threads.send target and thread scope
        A->>H: Explicit retry with same target and text
        H->>B: Start or queue peer prompt
        H-->>A: started/queued receipt
    end
```

## Chat authority

The host binds CLI and MCP calls to the requesting chat. Chat scope covers its own workspace and canonical strict descendants. Top-level chats also have same-directory access to subchats. Chat rules can require approval or block individual operations. Create and move approvals bind the canonical workspace and exact operation to the requesting chat. A verified independent local connection gets a separate non-owner identity.

```mermaid
flowchart LR
    Chat[Chat CLI or MCP] -->|Chat credential| Host
    Local[Independent CLI or MCP] -->|OS peer identity| Host
    Host --> Access[Scope, chat rules and exact approvals]
    Presets[Profile preset file] -->|Apply copies rules| Access
```

## Discovery and transcript disclosure

Thread and ACP session lists expose metadata filtered by the authenticated chat's workspace authority, including on later pages and state reads. `threads.resolve` returns metadata only; `threads.read` uses a separate transcript gate. Session resolution binds agent, opaque session ID, and canonical workspace, and never selects a chat. In the caller's own directory, only its own bound session resolves without approval; other session IDs pend before existence is checked so a same-directory chat collision cannot leak. Discovery and chat event snapshots omit transcript messages, queue text, diffs, and foreign titles.

## Permission approval lifecycle

```mermaid
sequenceDiagram
    participant Agent
    participant Host
    participant Owner
    Agent->>Host: threads.read without a standing grant or explicit allow
    Host-->>Agent: permission_request_pending with request_id
    Owner->>Host: approve or deny request at its exact scope
    alt approved
        Host-->>Agent: exact-scope grant created
        Agent->>Host: retry threads.read
        Host-->>Agent: thread content
    else denied
        Host-->>Agent: permission_request_denied
    end
```

Requests, grants, and audit events persist in the profile's `approvals.json` across restarts. Deleting a target thread invalidates its active grants, so a later read requires a fresh request. Deletion commits the chat removal first and invalidates the grants after it. The diagram shows where a storage error leaves state.

```mermaid
flowchart TD
    Prepare[Record pending deletion] -->|storage error| Early[store_error: chat, queue, receipts and approvals unchanged]
    Prepare --> Commit[Commit chat removal with dropped receipts]
    Commit -->|storage error| Restored[store_error: chat restored, pending record cancelled]
    Commit --> Finalize[Invalidate target grants once, clear pending record]
    Finalize -->|storage error| Late[store_error: chat absent, exact grants blocked until finalization succeeds]
    Finalize --> Removed[Deleted]
```

## Voice input

Dictation is optional and stays outside the transcript until the user accepts it. Settings persist provider metadata, but API keys never enter `state.json`: the Secret Service is tried first, then a private 0600 key file outside the repository. A `{file:PATH}` reference is stored as typed, and the user's file is checked when recording starts and read again for each transcription. Pinned GGML models install under `<profile>/managed/voice/` after SHA-256 verification.

```mermaid
flowchart LR
    Mic[cpal capture thread] --> Buffer[5 minute mono buffer]
    Buffer --> Worker[transcription worker]
    Worker --> Local[whisper.cpp GGML]
    Worker --> Api[OpenAI-compatible API]
    Local --> Caret[composer caret]
    Api --> Caret
```

The microphone button is a layout sibling of the composer input and the stop/send buttons, so the draft never runs underneath it. Recording is capped at five minutes; `Ctrl+Shift+Space` (or the keys chosen in Settings → Shortcuts) toggles it and `Esc` cancels without inserting text.

## Switching and forking

The pencil opens a modal with title and CLI fields. Renaming is local. A CLI change prepares a new segment and retains the old transcript and binding. The user can opt into carrying context. The first target prompt supplies a private, bounded context file and a direct instruction to read it before using the history. Deliver the file contents as ACP embedded context where supported, or explicitly attach the contents to the bootstrap prompt where a path could go unread. Treat the transferred transcript as historical data and include user and assistant messages only. The client can verify delivery to the adapter. The model's consumption is outside the protocol contract.

Fork opens a related modal with title, target CLI and a completed turn to branch from. It creates a separate thread with parent and anchor IDs. Use native ACP fork when its semantics match the selected point. For an older point without a native equivalent, seed a new session with the selected transcript prefix through the same handoff. Keep the parent unchanged. Materialize the handoff from the retained transcript when needed, keep it through the bootstrap request and clean it up on completion, failure or cancel. Preserve a clear retry path if delivery fails.

## Protocol and storage boundaries

Use the adapter's advertised list, load, resume, fork, configuration, commands, and usage data. Present unavailable operations in the relevant flow. Keep a locally imported or cached transcript accessible when an adapter is disconnected. Sessions with a lost binding recover explicitly. Treat adapter subprocesses as user-selected executables. Avoid printing configured environment values or transcript content in transport diagnostics. Persist app data with user-level access and retain compatibility with the prototype's scale setting.

`UiSettings::validate` checks the whole UI settings record before every state save. One invalid field rejects the entire save: threads, queues and settings stop persisting, and the only trace is `[store] ...` on stderr (`journalctl --user` for the installed app). Extend `validate` together with any new UI value range, such as a new right-pane tab index.

## Build channels

The right tabs persist as 0 Agent, 1 Git, 2 File Diff and 4 Issues. A project without issues shows Git instead of 4. Saved selections of the removed Terminal tab fall back to Git. The `alpha` Cargo feature and the installer flag are compatibility aliases.

[ACP v1](https://agentclientprotocol.com/protocol/v1/overview) · [OpenCode ACP](https://opencode.ai/docs/cli/acp/) · [Codex adapter](https://github.com/agentclientprotocol/codex-acp) · [Claude Code adapter](https://github.com/agentclientprotocol/claude-agent-acp) · [ACP registry](https://github.com/agentclientprotocol/registry) (Antigravity)

The CLI and built-in MCP bridge dispatch through the same local API catalog and caller authorization. See [Local API and agent operations](product.md) for entry points and configuration.
