# Server mode and tray

Background: [server-architecture-migration.md](server-architecture-migration.md).

## Why

The server with the agents and the projects runs on one machine (a laptop), the
window on another (a PC). The user gives work from the PC, switches the PC off,
and the work goes on. Later the user connects again, from any machine and later
from a phone, and finds the chats and agents as they are. On one machine the
same idea is the tray: the window closes and the work goes on.

Rule for every choice: nothing that keeps work moving may depend on a connected
window. A request that needs the user waits on the server and shows when a
window connects.

## Boundary

| Only the window (UI) | The server |
| --- | --- |
| Window, panes, tabs, scroll, focus, text selection, the selected chat | Chats, transcripts and the chat order |
| Composer drafts, attachments and screenshots before Send | Submitted messages and their attachments (uploaded from another machine) |
| Clipboard, long-paste conversion, file pickers for files to attach | Agent sessions, ACP adapters, their processes and idle release |
| Voice capture, transcription, models and keys (shared with a server on this computer) | Queues, dispatch, Stop and Send now, subagents and their reports |
| Which chat's File Diff is open | Agent permission prompts, approvals, chat rules and grants |
| | UI settings, shared by all windows (see [Several windows](#several-windows)) |
| Which server the window shows, the version check and the update dialog | Background jobs, the heavy-command queue, waking chats on issues |
| File Diff navigation, folder expansion, line highlight | Project files, Git status, diffs, Git actions, worktrees, project storage |
| Opening the system terminal or the browser on its own machine | Issues, skills, MCP connections, aliases, scripts and their output |
| The tray icon and its menu (in the local server process) | Connectors, managed installs, adapter updates, usage limits, import |
| | Keeping the machine awake while agents work, saving the state |

## What exists

- `akerflux host start`: a headless host. Same `Controller` and `ApiServer` as
  the desktop. Queues, subagent reports, jobs and issue wakes live there.
- A private Unix socket per profile (0600), owner token, JSON-RPC lines, about
  120 operations, scoped change events. No network listener.
- The desktop runs that host in its own process and calls the controller
  directly (about 80 changing and 75 reading methods). It refuses to start when
  another host owns the profile.
- Slint 1.19 ships `SystemTrayIcon` (StatusNotifierItem on Linux via `ksni`).
  This machine runs KDE Plasma on Wayland with a StatusNotifierWatcher.
- An unmerged branch `akerflux-remote-server` (88 commits behind) has an SSH
  relay and a reduced remote window that loads whole-profile snapshots. The
  live `state.json` here is 168 MB, so whole snapshots cannot work.

## Target

```mermaid
flowchart LR
    W1[Window: this computer] -->|profile socket| H1[Local server + tray]
    W2[Window: laptop] -->|ssh, host relay| R[Relay on the laptop] -->|profile socket| H2[Laptop server]
    CLI[CLI, MCP, agents] --> H1
    T[Terminal: akerflux --ssh laptop ...] -->|ssh| H2
    H1 --> A1[Agents and projects]
    H2 --> A2[Agents and projects]
```

- `akerflux` starts the local server (`host start --tray`) when none runs,
  waits for its socket, then opens the window as a client. It looks like one app.
- Closing the window ends the window process. The server stays in the tray.
  The tray menu opens a window or exits Akerflux: Exit Akerflux (or
  `akerflux host stop --exit`) closes the windows of that server and stops it.
- SIGTERM (`systemctl --user stop`, a shutdown) and SIGINT stop the server as
  `akerflux host stop` does: it saves, stops its agents and removes its socket.
- `akerflux window --ssh HOST` opens a window for a remote server. SSH carries
  the API to `akerflux host relay --start` there, which starts the server when
  needed and joins its socket as the owner. Later connections of the window
  run `host relay` without `--start`. Settings → Servers keeps the
  connections the user added by hand (`connections.json` beside the window
  settings; nothing is added by itself, a failing one stays). Connect opens
  such a window and keeps the current one, so windows of different servers can
  be open side by side. The title names the server.
- The server keeps the machine from sleeping while a turn, queue, job or
  script runs (logind inhibitor through `systemd-inhibit`).
- Version check on every connect. An older server gets a modal: update now,
  when idle (while the window stays open), or not now, with the number of
  chats and commands working there. A newer server is never downgraded; the
  modal says the window is older. A local server older than the window gets
  "Restart".

## Several windows

Akerflux opens as often as wanted, from the application menu or with
`akerflux window`, also for a server over SSH, for example one window on each
virtual desktop. All windows of a server show the same data.

| Same in all windows | Each window's own |
| --- | --- |
| Chats, messages, queue, issues | Open chat, scroll position, search |
| Settings: theme, scale, fonts, chat list, shortcuts, subagent limit, agents, skills, MCP | Composer draft and attachments before Send |
| | Both side panels (shown or hidden, width), the right panel's tab, folded project groups, open File Diff |

A window sends the server only the settings that it changed, and takes those
that others changed. The server keeps the latest open chat and panel layout,
and a new window starts from them. A window stays on its chat when it
reconnects. `akerflux threads select` shows the chat in every window.

One exception: while a window waits for its stopped server, the menu entry only
starts the server (below). Windows over SSH keep their voice settings on their
own computer and read them when they open.

## A lost server

Only Exit Akerflux closes windows: the server sets `exiting` in every sync
reply for 0.7 s before it stops and writes `exited` in its profile, so a local
window that missed the notice closes too. A starting server removes the file.
Any other loss (kill, crash, `host stop`, a machine that went off, a broken
network) shows a notice for 3 s, then a dialog over the window, which keeps
retrying every 3 s on a background thread (SSH with `ConnectTimeout=10`). A
window whose first connection fails opens with the dialog too.

```mermaid
flowchart LR
    L[Connection lost] --> E{exiting seen or exited file?}
    E -->|yes| C[Window closes]
    E -->|no, after 3 s| D[Dialog: what happened, Copy logs, Start the server, Close window]
    D -->|server back| W[Dialog closes]
```

- The dialog checks the server (`connection_check`): on this computer the
  socket, `host.log` and the journal of the profile's unit; over SSH the
  address, then one SSH session for the machine, build, status, server log and
  journal. The report goes to `connection-<server>.log` beside the window
  settings, with tokens, passwords and keys removed. **Copy logs** copies it;
  only this dialog has the button. If the machine does not answer, the report
  holds what this side knows and the dialog says the logs could not be fetched.
- Reconnects never start a server: a server stopped on purpose (`host stop`,
  `systemctl --user stop`) stays stopped, and the dialog says it is not
  running and waits for **Start the server**.
- **Start the server**: on this computer `ensure_running` and reconnect; over
  SSH one reconnect through `host relay --start`. `ensure_running` starts a
  server that has a systemd user unit (`akerflux-server.service` for the
  default profile, in `~/.config/systemd/user`, whatever it runs) with
  `systemctl --user start`, so `systemctl --user stop` keeps working;
  otherwise, and for a desktop window with its tray, `host start` directly.
- A local window in the dialog writes `window-waiting-<pid>` in the profile.
  The app icon (`akerflux` without arguments) then starts only the server and
  exits; the waiting window reconnects, and no second window opens.

## How the window becomes a client

The window keeps its `Controller` type but runs it as a replica: no store, no
workers. Changing methods forward to the server as one owner-only
`desktop.command`; reads stay local. `desktop.sync` returns what changed since
the last sync of that connection: chat metadata for all chats (with the last 3
messages), full transcripts only for open chats, and the runtime
views (session options, permission prompts, notices, diffs, import, approvals,
script runs and script lists). A command reply carries a sync, so the window
reads its own writes. Reconnecting is a new connection and starts with a full
sync.

A transcript comes from its latest messages back to the first: about 256 KB of
the newest, shown at once, then 4 MB chunks of older ones added above. Changes
to what the window already has go along. A window asks for this with
`newest_first`; if it or the server predates that, the chat loads from the first
message in 4 MB chunks and shows when complete.

The last opened chats stay open for the server (5, Settings → General), so going
back to one loads nothing. The server sends them only what changes. Messages
are shared, so comparing and keeping the sent copy costs it little.

```mermaid
sequenceDiagram
    participant UI as Window (replica)
    participant S as Server
    UI->>S: desktop.hello
    S-->>UI: build, profile, work in progress
    UI->>S: desktop.sync(open chats)
    S-->>UI: changed metadata, transcript chunks, views
    UI->>S: desktop.command(send, chat, text)
    S-->>UI: result and sync
    Note over S: the turn and the queue go on without a window
```

## Scripts

Background runs start on the server, so they go on without a window; their
reports and failures sync to the window. "Run in terminal" opens the system
terminal of the window's machine: for this computer in the workspace, for a
server over SSH as `ssh -t HOST 'cd WORKSPACE && COMMAND'`. Agents' `scripts
run` works on the server, also without a window.

## Install, update and release

```mermaid
flowchart LR
    I[akerflux server install HOST] --> M{--from}
    M -->|copy| C[this executable, same system only]
    M -->|release| RL[akerflux-server-TARGET.tar.gz]
    M -->|source| SRC[git clone/fetch, checkout REF, cargo build --features server]
    C & RL & SRC --> N[PROGRAM.new] --> V{starts?} -->|yes| SW[swap, keep PROGRAM.old, restart, check build]
    V -->|no| K[keep the old build]
    SW -->|no answer| RB[put PROGRAM.old back, restart]
    SW --> REC[PROGRAM.install.json]
```

- The record (`~/.local/bin/akerflux.install.json` by default) keeps the
  method, the repository, checkout, ref and features, the build and the
  systemd unit. `akerflux server update [HOST]` goes the same way; the window's
  "Update now" uses it, or copies its own build when the server has no record.
- A copy keeps the kind of build the server has. A server-only server gets the
  server-only twin of the window's build, which `install.sh` builds from the
  same checkout into `~/.local/lib/akerflux/akerflux-server`. Without it, or
  when it is from another commit, the update stops and the old build stays.
- A window or `--ssh` given only a host runs `~/.local/bin/akerflux` there,
  where `server install` puts it, else `akerflux` from PATH: SSH runs commands
  without the login files that add `~/.local/bin`.
- `--service` writes and enables the user unit `akerflux-server.service`.
- On a VPS without a desktop: `git clone … && ./install.sh --server` builds the
  server-only binary from source and writes the record, so `akerflux server
  update` later pulls and builds the same ref.
- [Local releases](release.md) include a Linux x86-64 server-only archive
  (`akerflux-server-x86_64-unknown-linux-gnu.tar.gz`). The DEB, RPM and AppImage
  each install the desktop executable, which can also serve windows. To update
  a server-only installation from one of those packages, use `--from release`
  or `--from source`.

## Versions: a new window needs no new server

```mermaid
flowchart LR
    H[desktop.hello: protocol, oldest window] --> W{window}
    W -->|protocol below the window's oldest server| U[dialog: update the server]
    W -->|window below the server's oldest window| N[dialog: update this window]
    W -->|fits, server build older| Q[Settings row: Update when idle]
    W -->|fits| OK[nothing]
```

- `desktop_sync::PROTOCOL`, `OLDEST_SERVER` and `OLDEST_WINDOW` decide; builds
  only fill the quiet row. Servers from before the field count as protocol 0
  and get one update. `the_window_protocol_changes_only_on_purpose` fails when
  a wire type in `desktop_sync.rs` changes until the pair (protocol,
  fingerprint) is written again, after deciding whether to raise the protocol.
- Installing a new window: close it and open it again; the server and its
  agents go on. `af`, the CLI and MCP of the new file work with the running
  server. A server whose file was replaced keeps running and starts, registers
  and hands out the new file (`build_info::program` drops ` (deleted)`;
  `server_mode::versions` checks it).
- A command in a terminal says when the server runs an older build, never
  restarts it. The server's build comes with the `auth` reply.

## Start with the system or on demand

Settings → Servers → Start, for the server the window shows, and
`akerflux server startup [HOST] [--system|--on-demand]`. With the system is
the default: `server install` and `install.sh` set it up unless the server's
profile keeps another choice (`startup.json`); `server install --on-demand`
opts out, updates keep it. A server-only build starts at boot as the systemd
user unit `akerflux-server.service` (another name for a non-default profile)
and lingering is enabled when allowed. A desktop build starts with the desktop
session from `~/.config/autostart`, so it has its tray. The state shown is the
machine's: the unit enabled, the autostart entry there. Switching only enables
or disables (never `--now`), so the running server and its agents go on.

A profile in a temporary folder (a test, a trial) never registers with the
account's configuration. A server with a lasting profile removes, at its start
and then hourly, the autostart entries of temporary profiles that are gone.

## Servers in WSL (Windows)

In the Windows build a connection is **SSH** or **WSL**. A WSL one names a
distribution from `wsl.exe --list` and runs what an SSH one runs, through
`wsl.exe -d NAME --exec sh -c …` (`src/wsl.rs`): no keys and no network. The
Windows build runs no server of its own; its first window keeps working as
before and Connect opens another one. Linux and macOS offer SSH only.

- Settings → Servers says when a distribution has no Akerflux and offers
  **Install server**: the latest release into `~/.local/bin` there, never a copy
  of the Windows executable. It needs `curl` or `wget` and x86-64 (the only
  server release). The server starts when a window connects.
- WSL [stops a distribution](https://learn.microsoft.com/en-us/windows/wsl/systemd)
  when no Windows process uses it; systemd services do not keep it (idle
  timeout 15 s by [default](https://learn.microsoft.com/en-us/windows/wsl/wsl-config)).
  So connecting leaves a hidden `wsl.exe` there that lasts while the server
  answers `host status`, and ends some 12 s after it stops. Agents go on with
  every window closed. The newest one replaces the older ones.
- `wsl --shutdown`, a Windows restart or sign-out end it all. Windows may sleep
  while agents work: the server's inhibitor reaches only the distribution.
- Files open in place as `\\wsl.localhost\NAME\…`, by the rules of a server on
  this computer, without "Copy" marks. A name Windows cannot open (`:`, a
  comma, a trailing dot, `CON`) opens as a copy.

```mermaid
flowchart LR
    W[Window on Windows] -->|wsl.exe, host relay| R[Relay] -->|profile socket| H[Server in WSL] --> A[Agents and projects]
    K[hidden wsl.exe] -.keeps the distribution while the server answers.-> H
```

## Terminal commands

The standard commands work against the server on the server itself, and from
another machine with `akerflux --ssh HOST COMMAND` (the server's CLI runs there
and joins its own socket). Commands that need a window: `window` itself, and
"Run in terminal" scripts started by agents open the terminal on the server's
machine.

## Keeping the server awake

While work runs, the server holds a logind inhibitor for sleep, idle and the
lid switch. If the lid inhibitor is refused it holds sleep and idle only. To
keep a laptop server working with the lid closed, set
`HandleLidSwitch=ignore` (and `HandleLidSwitchExternalPower=ignore`) in
`/etc/systemd/logind.conf`. A server that must run without a login session
needs `loginctl enable-linger USER` and the user unit from `--service`.

## Where functionality can get lost, and the check

| Risk | Check |
| --- | --- |
| A changing method still runs locally in the window | Replica has no store and no workers; a test sends, creates and deletes through a client and reads the result from the server |
| Work that only the desktop did (approvals sync, adapter updates, diff refresh) | Acceptance test runs with no window at all |
| Turn ends while no window is connected | Start a turn, kill the window, the server finishes it and runs the queue, reconnect shows all of it |
| Large transcripts | Chunked transcript sync, test with a long transcript |
| Local paths on a remote server | Folder fields take server paths; attachments go up as bytes |
| Two windows on one server | Each window keeps its selection and File Diff; the server keeps diff contents while any window shows them |

## What is done

Server lifecycle and tray, the window as a client
over the socket or SSH, `desktop.sync`, `desktop.command` and `desktop.call`,
install, update and release builds, `--ssh` for the CLI, and the parity work
below. A window reaches the server in three ways:

- `desktop.sync`: what changed for this connection (chats, transcripts in
  chunks, views, settings, issue, MCP and storage revisions, worktrees, diffs,
  scripts, adapter updates).
- `desktop.command`: a change, answered with the result and a sync.
- `desktop.call`: a typed request on a second connection that any thread may
  send: stores (issues, storage, scripts), Git, file reads, uploads, Chat
  Permissions. Calls that start an agent (usage limits, commit message,
  connector check and scan) run on a server worker and on a third connection.

## Parity with main

Every area of main, from Astra's inventory (`#61604`) of `4f86ecb`. ✓ works;
"one machine" is a window with a server on this computer, "SSH" a window with a
server on another machine. Verified: **T** integration test in
`tests/it/server_mode/` (separate server process, private sshd), **U** unit
test, **H** by hand, **A** Astra's independent check, **C** code read only, not run yet.

| Area | What | One machine | SSH | Verified |
| --- | --- | --- | --- | --- |
| Sidebar | search, sort, group, collapse, drag, reorder, status, select | ✓ | ✓, drag checks folders on the server | T two windows keep their own selection, deleted chat clears it, a background window repaints when focused; A drag into a folder only on the server; C the rest |
| Sidebar | create, rename, delete, switch connector, fork, workspace change | ✓ | ✓, paths checked on the server | T workspaces only on the server, window over SSH keeps its chats |
| Folders | choose a folder: New chat, chat header, Import, moved workspace | system dialog | the server's folders in the window's own browser | T browser over a fake server, folder listing over SSH |
| Sessions | scope, page, select, batch import, restore history, options | ✓ | ✓ | T paged import over SSH; C session options |
| Chat | send, queue, steer, send now, cancel, stop, compact, notices, choices | ✓ | ✓ | T acceptance (turn and queue without a window), pending adapter question over SSH |
| Chat | drafts | ✓ per window, as on main | ✓ | C |
| Content | history, find, Markdown, expansion, selection, copy, quote | ✓ | ✓ | T long transcript, rename during a long sync; C rendering is main's |
| Content | drop, paste, choose files, screenshots, preview | ✓ | ✓, files go up as bytes in 8 MiB parts, up to 256 MiB | T binary and text file survive the SSH client; A 49 MiB file; C screenshots |
| Content | links and line references | ✓ | ✓, server file opens as a local copy | C |
| Diff | refresh, browse, collapse, wrap, syntax, annotate, ask | ✓ | ✓ | T diff stays open in one window when another closes it, reconnect with the timer running |
| Diff | open, reveal, run externally | ✓ | open: local copy; reveal: terminal in the folder; run: `ssh -t` | C |
| Git | status, history, file and commit diffs, all actions | ✓ | ✓ | T status, file diff and stage over SSH; H status on a second machine; C other actions (same call) |
| Git | suggest commit message | ✓ on the server | ✓ on the server | T over SSH |
| Issues | enable, board, statuses, categories, executors, create, edit, move, reply | ✓ | ✓ | T issues tab, configure and create over SSH, move wakes the chat without a window; C reply files |
| Project and chat | access, rules, presets, roles, groups, notes, shared, aliases | ✓ | ✓ | T Chat Permissions dialog, saved roles and groups and removed aliases show at once; A the same over SSH |
| Project and chat | skills, MCP, worktrees, cleanup, protect main, start agent | ✓ | ✓ | T MCP panel, profile skills both ways over SSH; A worktree with an unmerged commit warns before removal, cleanup, protect main |
| Scripts | list, filter, edit, delete, terminal or background, stop, reports | ✓ | ✓, terminal runs `ssh -t` | T Scripts dialog, edit over SSH, background run without a window |
| Scripts | output tail, pause, earlier, latest, copy, ask, open log | ✓ | ✓, read in parts | T tail read over SSH; A Ask attaches a 70 KB server log |
| Settings | theme, scale, fonts, sizes, sort, panels, defaults, child limit | ✓ | ✓ | T `preferences set` reaches an open window |
| Settings | configuration folder | ✓ | not shown, see below | C |
| Settings | Servers: start, update, connections added by hand | ✓ | ✓ | T connections add, edit, remove, shared by windows; start choice through the server |
| Connections | enable, archive, add, remove, fields, modes, steering, peer policy | ✓ | ✓ | C (forwarded commands) |
| Connections | detect, scan, check | ✓ | ✓ on the server | T over SSH |
| Connections | sign in | ✓ | browser on the server, see below | C |
| Connections | install, update now or later, cancel | ✓ | ✓ | T actions reach the server; C banner |
| Connections | usage limits | ✓ | ✓ | T agent tab reads limits from the server connector |
| Permissions | pending decisions, allow, deny, revoke, chat rules, presets, ACP prompts | ✓ | ✓ | T pending question over SSH, Chat Permissions dialog |
| Window side | voice, keys, models, shortcuts, clipboard, browser, diagnostics | ✓ | ✓, on the window's machine | T local voice folders; C the rest |
| Services | workers, queue, timeouts, import, subscriptions, child reports, approvals, recovery, issue wakes, jobs, script reports, adapter updates, limits, aliases, worktrees, outside edits, Git refresh, events, saving | ✓ | ✓ | T acceptance, issue wake, background script, restart; main's suite for the host |
| Terminal | all commands | ✓ | ✓ `akerflux --ssh HOST ...` | A 120 catalog IDs and 22 CLI exit codes on both routes |
| MCP | 14 default tools, resources | ✓ | ✓ through the server's CLI | A both stdio bridges |
| Life | close the window, tray, exit, lost server, reconnect, two windows, update | ✓ | ✓ (tray only here) | T reconnect after restart and broken SSH, exit notice, killed server, no blocking while a machine does not answer, icon joins a waiting window, the dialog; H Exit Akerflux from the tray menu on a private session bus closes two windows, kill, icon and SSH loss on a private KWin |

Differences and what does not work yet:

- Sign-in over SSH runs on the server, so the browser opens there. A server
  without a desktop cannot finish it: sign in on that machine or with the
  agent's own CLI there. Cancel in the window only stops waiting.
- Settings → configuration folder is not shown for an SSH server: the folder
  is on the other machine. Reach it with `ssh HOST`.
- Open and reveal across machines: a server file opens as a copy in
  `~/.cache/akerflux/server-files/`, reveal opens a terminal in the folder.
  Editing that copy does not change the server's file.
- Permission presets import and export read and write a file on the window's
  machine; the library itself is the server's.
- A system file dialog shows the window's machine, so a window over SSH
  chooses folders in its own browser of the server's folders
  (`Call::Folders`, protocol 2). Hidden folders are not listed; type their
  path. A protocol 1 server cannot list folders: type the path, or update it.
  Attachments, voice models and permission preset files stay on the window's
  machine on purpose.
- The adapter update age ("checked N min ago") uses the server's clock.
- The tray exists only for a server on this computer.
- Not run yet (C rows): they use the same calls as the tested rows, but
  nobody clicked them over SSH.

## Testing on this machine

Isolated profiles only, never the running app or its profile.

- WSL: there is no WSL here. A stand-in script runs what follows `--exec`
  (`tests/it/server_mode/wsl.rs`); a connection may name it in its `ssh` field.
  `AKERFLUX_WSL` replaces wsl.exe for the list of distributions. Only Windows
  shows how the real `wsl.exe` passes arguments, keeps a distribution and
  opens `\\wsl.localhost`.
- SSH: a private `sshd` on `127.0.0.1` with throwaway keys and its own
  `ssh_config`; `AKERFLUX_SSH="ssh -F DIR/ssh_config"` or `SshTarget.ssh`
  points Akerflux at it. `~/.ssh` is not used.
- Window (KDE): `kwin_wayland --virtual --socket NAME` inside a private D-Bus
  session, so nothing reaches the user's screen or panel; `spectacle -b -n -f -o
  FILE` takes the screenshot there. The session must activate no services: a
  plain `dbus-run-session` starts desktop services that abort without a display
  and flood the system with core dumps. Start it as `dbus-run-session
  --config-file=FILE` with a config that has no service directories:

  ```xml
  <busconfig>
    <type>session</type>
    <listen>unix:tmpdir=/tmp</listen>
    <auth>EXTERNAL</auth>
    <policy context="default">
      <allow send_destination="*" eavesdrop="true"/>
      <allow eavesdrop="true"/>
      <allow own="*"/>
    </policy>
  </busconfig>
  ```

  Without a StatusNotifierWatcher the tray logs an error and the server goes on.
  A small watcher on the private bus (Python, `Gio`) lets the tray register, and
  a dbusmenu `Event` clicks its items.

## Verified and assumed

Verified here by tests on 2026-12-29: 32 server-mode tests in
`tests/it/server_mode/` (the acceptance scenario; reconnect after a server
restart and after a broken SSH link mid-turn; long transcripts and a rename
during a chunked sync; two windows with their own selection and File Diff; a
background window that repaints when focused; `preferences set` reaching a
window; Chat Permissions, Scripts, MCP, Issues, usage limits, roles, groups and
aliases in a local window; workspaces, files, Git, scripts, issues, connectors
and commit messages over SSH; install and update over SSH). Astra (`#61604`)
wrote most of them independently from main. The full suite passes: 456 unit, 3
binary and 573 integration tests, 22 ignored as marked.

Astra's SSH harness (`server_mode::parity::through_ssh`, one case per process,
disposable folders on the second machine) passed the seven cases that failed at
`15b78c2`: `inactive`, `worktrees`, `upload` (49 MiB), `scripts` (Ask on a 70 KB
log), `drag`, `storage` and `aliases`, plus `active` and `reopen`. A window
without a display that cannot start its remote server exits with code 3. The
“Loading messages…” overlay at startup came from a command reply that brought the transcript
without a repaint. A unit test covers it, and Astra's A/B on the second machine
(Winit on a private Xwayland display without a window manager, saved chat
opened over SSH, focused after 3 s) showed the overlay at 4 and 8 s on
`15b78c2` and not on `a5d46d3`. Astra also passed the isolated filesystem case
(`an_ssh_window_uses_workspaces_that_exist_only_on_the_server`, ignored here for
lack of bubblewrap user namespaces), 33 server tests in all.

Verified here by hand (round 1): a window starts the server and renders as its
client; closing the window leaves the server running; the server-only build
links only libc, libm and libgcc_s; `window` in that build says it has no
window; the standard commands work against it, also through `akerflux --ssh`;
the SSH relay starts a remote server that outlives the SSH session. Astra
checked the tray on a private session bus and the version dialogs on a private
KWin.

Verified by hand on a second machine (Arch Linux laptop, 2026-12-29): the
server-only release build installed with `server install HOST --from copy
--program ~/.local/share/akerflux-server-test/bin/akerflux --remote-profile
~/.local/share/akerflux-server-test/profile`, beside the existing install and
profile; the server answered with the same build; `version`, `threads list`,
`catalog`, `issue board` and `preferences get` through `akerflux --ssh`; a
chat created there in a folder that exists only on that machine; a window over
SSH (off-screen KWin here) titled with the host, showing that chat and its Git
panel with the laptop's repository.

Verified by hand (round 6, private KWin and session bus): Exit Akerflux
clicked in the real tray menu closed two windows and the server within 0.7 s,
exit code 0; a server killed with SIGKILL left its window open with the dialog
and the report; `akerflux` then started only the server, and the same window
reconnected; a window over SSH whose sshd stopped showed the dialog, with
"does not answer" and the logs not fetched.

Assumed: the tray icon in the Plasma panel of a real session; `systemd-inhibit`
allowed for the user's session; the release workflow on GitHub (not run); the
C rows of the parity table.
