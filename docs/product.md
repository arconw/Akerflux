# Akerflux: product

Native desktop client for coding agents (Codex, Claude Code, OpenCode, Antigravity, …), Zed-style. Talks to agents over ACP.

## Layout

Threads list (left) · Agent chat (center) · Agent, Git, File Diff and, when a project uses them, [Issues](issues.md) tabs (right).
The Git tab keeps file lists and history; per-file diffs open in File Diff. File Diff history mode names its commit, branch and subject in Ask references, while working-tree references carry an uncommitted-changes marker.

File Diff highlights supported languages and previews PNG, JPEG, WebP and GIF.
Settings → Appearance → File Diff chooses what happens to lines wider than the pane: scroll the code sideways (default) or wrap it.
All files hides unchanged dotfiles until **Show hidden files** is enabled.
Right-click a file or folder to open it in a system app or file manager. Runnable
files and folders can be run or opened in the system terminal.
Chat links to audio and video files in the workspace open in the system player, with
**Show in folder** next to them. Links to folders open in the file manager.
In the preview of a file an agent sent, **Open in system app** opens a text document
(txt, md, log, csv, tsv, json) or picture itself, or a copy over SSH. Other supported
files open as copies; scripts and programs do not open. A copy is called one: on top
of the preview, on the button (also File Diff **Open** and **Open log** over SSH) and
in its file name, `Copy of …`. A server in WSL counts as this computer: its files
open in place through `\\wsl.localhost` ([server mode](server-mode.md#servers-in-wsl-windows)).

## Features

- **Threads:** import from agent CLIs, rename, fork from local or imported history, and compact. The sidebar groups chats by project folder. Custom, the default sort, keeps the order chats are dragged into; the others sort by name or date. In every sort a chat can be dragged under another chat, to the top level or to another project ([rules](architecture.md#chat-order-and-moves)). Each row shows the [official icon of its provider](provider-icons.md); Settings → Appearance → Provider logos sets the size (50–150%, 70% by default). Connector cards in Settings → Agents show the same icons at a fixed size. Chats and projects take one line: a tooltip shows the full title, status, agent and folder of a chat, or the folder of a project. The buttons on a project start a chat in its folder and import sessions already limited to it. A blinking dot marks a chat that needs approval, a red dot one that failed or lost its connection.
- **Thinking:** the first line sits beside the heading. The chevron opens the full thought.
- **Session warnings:** ACP notices stay visible in the transcript. Repeated instruction-budget and model-resume warnings appear once per distinct warning.
- **Host updates:** the prompts the host writes for an agent, such as `[Akerflux] Subagent update`, are not shown in the chat. The agent receives them, and the `akerflux` CLI still lists them. A paused queue shows an update that waits there.
- **Tool calls:** first 2 lines shown, rest collapsed; expand/collapse.
- **Message select mode:** the Select button over the transcript checks whole messages to copy the chat, copy checked messages, or quote them into the composer.
- **Queue:** input sent while the agent is running is queued. Each item: send now, edit, cancel. Where the connector steers running turns (on unless you turn it off), your queued messages go into the turn one at a time when a tool call ends; if none ends, the first is the next prompt. A slash command and what follows it wait for a prompt of their own. The message you edit and those after it wait. Messages of other agents go in the same way, unless sent with `--after-turn`, and tell the recipient that they are not from you. A report that a subagent waits for a decision, failed or disconnected goes in at once; other host notices stay queued. Unclear steering results keep the row for you to decide. `Ctrl+Enter` (`⌘+Enter` on macOS) interrupts the turn and sends your queued messages and the typed one as one prompt; with neither, nothing is interrupted. `Esc` stops the agent of the shown chat, not its subagents, after anything it closes or cancels. A parent agent can steer its child at once with `af send ID TEXT --urgent`; when steering is unavailable the message is queued first. Stop interrupts the turn and sends the first queued message; a second Stop keeps the queue paused.
- **Heavy commands:** builds and test suites of all agents [take turns](jobs.md) with `af run`. While a command of the chat waits, the badge over the composer names whom it waits for.
- **Background jobs:** an agent starts a long command with `af bg` or `af run --bg` and ends its turn. The [result](jobs.md#background-jobs) wakes the chat. Between turns the badge shows the jobs of the chat and stops them. After a restart a chat is woken when its background work was [interrupted](jobs.md#after-a-restart).
- **Composer controls:** permission mode (manual, accept, plan, bypass), fast mode, reasoning, model.
- **Voice input.** Dictate into the composer with a local Whisper model, an optional Parakeet TDT v3 model, or an OpenAI-compatible `/v1/audio/transcriptions` API. `Ctrl+Shift+Space` toggles recording (see Shortcuts), `Esc` cancels, and the transcript is inserted at the caret. Download models and configure providers in Settings → Voice input. The API key field accepts the key itself or a reference to a key file, `{file:PATH}` (for example `{file:~/key/openai}`; absolute or `~/` paths only). The settings keep only the reference, and the file is checked when recording starts and read again for the request. `install.sh` enables `voice-capture` and `voice-local` when their dependencies are installed. Parakeet is available in builds with `voice-parakeet`.
- **Pasted text attachments:** pastes up to 256 KiB stay inline in the draft; larger pastes up to 100 MiB are saved as `.txt` files under `<profile>/pasted-text/` and attached as files. Inline markers read the start of the text (for example `[Lorem ipsum dolor sit…]`) and are disambiguated with a number when they collide.
- **Attachment markers:** markers such as `[image 2]` or `[Report…]` are atomic in the composer: the caret skips them, Backspace/Delete removes the whole marker and its attachment, and selections expand to cover them. Clicking a marker in the composer or in a sent message opens an image, text, or file preview; close it with the X button, Esc, or a click outside.
- **File drops:** native file drop works on Windows, macOS and X11. It is unavailable on Wayland for now; the file picker and clipboard paste still add attachments.
- **Settings → Shortcuts:** the keys that send (`Enter`), interrupt and send (`Ctrl+Enter`), dictate (`Ctrl+Shift+Space`), save an issue and commit (`Ctrl+Enter`) can be changed. A choice is `Enter` with `Ctrl` or `Alt`, a function key, or `Ctrl` with a letter, digit or Space; letters follow the key in every layout. Editing and dialog keys are listed and fixed.
- **Settings → Appearance:** theme (eight dark and four light), interface scale, font sizes, text spacing, and expansion defaults for thinking and tool calls.
- **Agents (settings):** add named ACP connectors from Claude Code, Codex, OpenCode, Antigravity, or Custom ACP templates. Each has its own command, arguments, environment, and enable switch. **Download & Install** verifies and reuses an app-managed package for supported templates. Deleting a connector disconnects its chats and keeps their history. **Default permission mode** sets the mode in which new chats and subagents start (`akerflux agents config ID --default-mode MODE`); existing chats keep theirs. The list holds the modes that the last session offered, so it appears after the first chat. If a new session does not offer the mode, the chat says so and stays in the mode of the adapter.
- **Skills (settings):** manage profile-owned skills with validated unique names, descriptions, Markdown bodies and an enabled switch. Enabled skills add their name and description to agent prompts; agents expand the body with `akerflux skill show NAME`. Disabled skills stay editable and deletable in Settings.
- **Agent terminal permissions:** the collapsed “Akerflux Terminal Command Permissions” section in Settings lists catalog groups and actions with all/none/mixed switches. The persisted policy is enforced server-side on every agent call and applies immediately to running callers.
- **Chat scripts:** named multiline shell commands managed from the chat in global or exact-folder scope. Manage adds, edits and deletes with confirmation; Run starts the selected script in the workspace. Each script can open the system terminal or show live background output in chat. See [scripts](scripts.md) and `akerflux scripts list|add|edit|remove|run`.
- **Agent Skill:** the portable `akerflux` skill is a short page for every chat (shared aliases first, then heavy commands, messages and authority) and parts for issues, subagents, other chats, the full CLI and failures. A session gets the aliases of its project in its first message, and a chat gets a part before its first command that the part has rules for. See [agent-skill.md](agent-skill.md).
- **Subagents:** user-created ACP chats receive a host-scoped grant for their own children, subject to the chat’s permissions. Agents learn the workflow with `akerflux skill show subagents`. Child chats can use another enabled connector and model. The sidebar nests their read-only transcripts under the parent. A finished child turn wakes its parent with a host notice prompt that carries the final reply (`subagents wait` blocks in-turn instead). Long replies are truncated and name the command that reads the full message. A child that ends its reply with a question has the status `waiting_for_decision` until the next message to it: the notice repeats the question above the reply, and the sidebar marks the child and counts the questions on its parent. A running child without any output for 15 minutes, or 45 while it runs a command, brings its parent one notice that it may be stalled; nothing is stopped. It also names new commits, whether they are pushed, and uncommitted files. A turn that ends without a reply while the child still has processes running sends its notice only when the child goes on, its processes end or 10 minutes pass. A completed turn without a result sends no notice, and reading the child withdraws a notice that is still queued. Each parent has a host-enforced limit of 10 child chats by default; Settings → General → Subagents sets it (1–50). Stopping a parent cancels only its turn; children keep running and updates wait in its paused queue until a send resumes dispatch. The owner can stop one or all direct children with `subagents stop`; the user can stop an individual child in its chat. A user stop notifies the parent to wait for instructions. Dragging a chat to another parent notifies the old and the new one. The parent or user can delete them.
- **Issues:** agents and the user share a task list of the project, by status and category. A click opens an issue with its editable text, files, pictures and voice input; replies of agents stay below it with links to the chat and the diff. See [issues](issues.md).
- **MCP:** `akerflux mcp serve` exposes a policy-scoped stdio MCP tool and resource set to ACP agents without inheriting terminal grants.
- **Layout:** the threads list and right panel are resizable. Each has a button in the chat header that hides and shows it.
- **Persistence:** the app remembers UI state between runs: panel sizes and visibility, all settings, agent configs.
- **Dynamic:** modes, models, reasoning levels and options are fetched from the target CLI and changed on it directly. Nothing is hardcoded.

## Architecture

```mermaid
flowchart LR
    UI[Slint UI] <--> Core[App core]
    Core <--> ACP[ACP client]
    ACP <--> A1[Codex]
    ACP <--> A2[Claude Code]
    ACP <--> A3[OpenCode]
    ACP <--> A4[Antigravity]
    Core --> Store[(Threads store)]
    Core --> Git[git diff]
```

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running: send
    Running --> Running: send / queue
    Running --> Idle: done, queue empty
    Running --> Running: done, next from queue
    Running --> Idle: stop
```

## Run

```sh
cargo run
```

The app stores threads and settings in `$XDG_CONFIG_HOME/akerflux/state.json`
(`%APPDATA%` on Windows). Set `XDG_CONFIG_HOME` to a disposable directory for
isolated runs. Tests: `cargo test --all-targets`; the Slint window callbacks run
headlessly in `tests/it/ui_actions.rs`.

## Connecting agents

Agents are local ACP servers over stdio. Configure `command`, `args` and `env`
in Settings, or keep the PATH defaults. Desktop and host launches import PATH
from the user's login shell once at startup, so tools installed by version
managers are found; set `AKERFLUX_NO_SHELL_ENV=1` to keep the inherited PATH.
The Settings agent cards offer
**Download & Install** for the current OS and architecture when no working copy
is found, or when **Test** of the found one failed. A copy that you installed is
used as it is and never updated by Akerflux. An installation takes the newest
release. When the release list cannot be read, it takes the version of the
managed catalog, which pins OpenCode 2.6.7, Codex ACP 2.12.1 with its Codex CLI
0.172.0 and Node.js 24.11.1 runtime, the standalone Claude ACP 0.113.0 archive
with its paired CLI, and Google's Antigravity adapter 1.6.2 from the ACP
registry. Packages are staged and verified under `<profile>/managed/agents`;
PATH, user-owned installations and CLI login data are left intact. Codex on musl Linux
is reported as unsupported because no official portable Node build exists, and
so is Antigravity, which has no musl build.
The same operations are available as `akerflux agents catalog`,
`akerflux agents install <agent> --wait`, `akerflux agents status <agent>` and
`akerflux agents cancel <agent>`.

The desktop app checks for newer releases of installed managed packages at
startup, every 2 hours, and when Settings → Agents opens. It offers them in a
window and downloads only on request. Connectors move to a new package after it
passes the connection check. A package that fails it is removed, and one that no
connector uses gets no update offers. OpenCode keeps one data folder for every
copy: 1.x cannot open data that only 2.x has written.

- **OpenCode:** `opencode` / `acp`. Verified with 1.19.6 for initialize,
  streaming, cancel, session configuration, import/restart, handoff and fork,
  and with 2.6.7 for installation, initialize and a new session.
- **Codex:** official `codex-acp` (verified with
  `@agentclientprotocol/codex-acp` 2.12.1 and Codex CLI 0.172.0). Verified for
  initialize, prompts, import/restart, OpenCode-to-Codex handoff and compaction.
- **Claude Code:** used with the managed Claude ACP adapter. Automated tests
  cover its contract with the ACP fixture.
- **Antigravity:** `agy` / `acp --process-per-session`. Verified with 1.6.4 and a
  Google account for initialize, streaming, session configuration, approvals,
  cancel, compaction, import/restart and subagents as parent and child. It has no
  `_session/steering`: a second `session/prompt` steers the running turn, except
  while an approval is open.

The Agent tab of the right panel shows the [usage limits](usage-limits.md) that the
connector of the chat reports. A parent agent can read those of its subagents.

### Antigravity sign-in

Akerflux never reads or stores Google tokens; the adapter keeps its own login.

- **Google account:** press **Sign in with Google** in the connector's card in
  Settings → Agents and finish in the browser. Without a browser, run
  `agy acp --login` in a terminal.
- **Gemini API key:** add `GEMINI_API_KEY=your-key` to the connector's Env. The
  key then takes precedence over the Google login. It is stored in the profile's
  settings as plain text, like every connector variable. Google checks the key
  on the first message, so **Test** passes with a wrong one.

Chats of one folder share its diff and Git state. A switch between them keeps the state on screen, unless a turn
is running in the repository, a shell is open for it, or the window was inactive since the last read. A finished
turn, a Git action and Refresh read it again at once, and a switch to another folder always does. File Diff and the
Git tab show when their state was read.

The window reads the contents of changed files when the Diff tab opens, for the selected chat's folder, and releases
them when another folder is selected or the right panel closes. `diff.get` always returns the contents.

Agents of unused chats are stopped after ten minutes to free memory and start
again with the same session on the next message. An agent that still runs a
background command stays connected.

## Chat permissions, presets and the agent skill

**Allow all** is on by default in the global rules. Folders inherit it and store
nothing until customized. With Allow all on, chats can act across folders and
Akerflux selects Allow once for harness tool permissions. Explicit Ask and
Block rules, connector limits and requests for a user decision still apply.

Open Permissions from a chat's Actions menu. Chat rules apply to the CLI and
MCP using the same chat identity. A matching approval is reused for its target.
An independent local agent can call agent operations in its profile. Grant
issuance and approval decisions require explicit owner access.
Existing standalone tokens issued with `grant issue` retain their configured
operation allowlist.

The preset selector manages rules for all permission groups. Presets are shared
by the profile's chats. Applying one copies its rules to that chat. Import adds
new names to the shared list. Export writes the entire list as one JSON file.

New default profiles use `~/.akerflux` on Linux and macOS and
`%USERPROFILE%\.akerflux` on Windows. The desktop and CLI honor
`AKERFLUX_PROFILE`. Existing profiles retain their location. Settings → General
opens the `config/` folder, where `settings.json` and
`permission-presets.json` can be synced independently. Chat state and
credentials stay outside that folder. Synchronized files load when the
profile starts. Terminal host access currently uses Unix sockets.

Install the skill into a project so OpenCode or Codex can discover it:

```sh
akerflux skill install /path/to/project
```

The tested path is `/path/to/project/.agents/skills/akerflux/SKILL.md`. Both
OpenCode and Codex scan project `.agents/skills` directories. Re-run with
`--force` to refresh an existing copy; `akerflux skill show` prints the bundled
page for every chat and `akerflux skill show PART` one of its parts, such as
`subagents` for the subagent workflow, also offline. In a chat that one ends
with the roles, notes and aliases of the project. A chat gets a part before its
first command that the part has rules for (see [agent-skill.md](agent-skill.md)).
`akerflux skill show NAME` expands an enabled profile skill through the host.
Profile skills are managed with `akerflux skills list|show|add|edit|enable|disable|delete`
or in Settings → Skills.

## MCP connections and workspace context

The sidebar uses the chat's workspace directory as its project. The project
gear opens Access, MCP, Skills, [Aliases](aliases.md), and
[Roles, Notes and .akerflux](project-storage.md) for new subagents, and
[Worktrees](worktrees.md). Global, folder
and agent settings resolve in that order. A folder or agent can override each MCP connection or skill
independently. An off entry stays in the settings catalog and is omitted from
the MCP session configuration and skill prompt hints. Configure a new chat
before its first connection with **Configure** in the New chat dialog.

Folder settings are stored in `config/projects.json` in the active profile.
Agents with project access can call `projects.access`, `projects.mcp` and
`projects.skills`, or use `akerflux projects <access|mcp|skills> <json-file>`.
The request includes an absolute `workspace` and may include `thread` for
agent settings. MCP and skill actions are `list`, `add`, `edit`, `remove`
and `enabled`. A parent can set initial `mcp_enabled` and `skill_enabled`
maps and optional `mcp_connections` and `skills` lists with
`subagents create --configuration <json-file>`, subject to project permissions.

Settings → Access contains global rules and pending and active approvals by
category. Approval history opens on demand and shows a timeline per request.

Settings → MCP connections stores shared entries in `config/mcp-connections.json`.
Use names and short descriptions for discovery. Agent settings let each chat
override inherited connections. Connections enabled globally apply across the profile.
Changes apply on reconnect or before the next turn. Active turns continue with
their existing connections.

Connection settings accept JSON for stdio (`command`, `args`, `env`) or
HTTP/SSE (`type`, `url`, `headers`) when the adapter supports the transport.
Keep credentials in the user's protected profile. Agent discovery returns
descriptions and identifiers. The profile owner can inspect the complete configuration in Settings.
Global Allow all and explicit shared MCP permissions also let agents manage active connections.

`akerflux mcp list` shows available connections. Use `mcp search` to look up
other entries and `mcp show` for the detailed description. Agents can add or
edit inactive entries through `mcp add`, `mcp edit` and `mcp remove`, subject
to chat permissions.

The Agent pane lists instruction files and skills found for the workspace.
ACP session setup supplies the workspace directory. Akerflux adds context for
ancestor instructions outside Codex's project root and for compatible file names
or skill layouts the adapter does not read. A symlink to the same instruction file
appears once. Standard ACP session responses do not confirm which files the model
loaded. Skills that Codex advertises as session commands are shown separately.

Live smoke tests are opt-in and must select one flow, because each test asserts
that its own agent is enabled. For example:

```sh
AKERFLUX_LIVE_ACP=opencode cargo test --test it app_live::opencode_reads_a_file_and_completes -- --ignored --test-threads=1
```

Run the whole `app_live::` module with `AKERFLUX_LIVE_ACP=all` only when both OpenCode and
the pinned Codex adapter are installed. Filter by any test name from
`tests/it/app_live.rs` (for example `codex_compacts` or `opencode_cancels`) and set
`AKERFLUX_LIVE_SCRATCH=<dir>` to redirect live workspaces.

## Status

Chat turns, streaming transcript, queue, permissions, persisted UI settings,
adapter-supplied session configuration, import, fork and adapter-advertised
compaction run over ACP. The Git panel shows the selected repository's staged
and working-tree changes, commit graph, and selectable diffs. It supports
staging, commits, branches, remote sync, stash, and history actions. With an
empty index, Commit stages the working-tree changes before writing the commit.
The normal Slint window starts, and its callbacks and models are exercised with the headless
Slint backend.

## Interoperability limits

- ACP v1 only. Operations not advertised by the adapter stay disabled with an
  explanatory message.
- Fork uses an anchored transcript handoff rather than native `session/fork`;
  the pinned schema has no fork cursor. Delivery is verified at the ACP request,
  but model consumption is outside the protocol contract.
- Compaction requires an advertised compact command. OpenCode 1.19.6 does not
  advertise one, so Compact stays disabled there; Codex 2.12.1 advertises
  `/compact`.
- Session configuration is adapter-defined; rejected or unsupported changes
  roll back to the authoritative value. Sign-in happens in the
  agent's CLI, except for [Antigravity](#antigravity-sign-in).
