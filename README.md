<div align="center">

<a href="https://arconw.github.io/Akerflux/"><img src="ui/icons/akerflux.svg" width="104" height="104" alt="Akerflux website"></a>

<h1>Akerflux</h1>

A native desktop app for **Codex, Claude Code, OpenCode and Antigravity**, built with Rust and Slint. Delegate work across agents, keep them running on a server, track issues and review Git changes beside the chat.

<p align="center">
  <a href="docs/images/read-receipts.png"><img src="docs/images/read-receipts.png" width="100%" alt="Codex coordinates 14 subagents alongside a Rust diff"></a>
</p>

<p align="center">
  <a href="docs/images/receipt-review.png"><img src="docs/images/receipt-review.png" width="100%" alt="Claude Code traces an out-of-order receipt beside the project’s Issues panel"></a>
</p>

<p align="center">
  <a href="https://www.youtube.com/@arco9-lab"><img src="docs/images/channel-icon.png" alt="Arco9 Lab" width="30" align="absmiddle"></a>&nbsp;
  <a href="https://www.youtube.com/@arco9-lab"><b>Arco9 Lab on YouTube</b></a>
</p>

</div>

## Download and install

<div align="center">

<p align="center">
  <a href="https://github.com/arconw/akerflux/releases/latest/download/akerflux-linux-x64.deb"><img src="docs/images/download-ubuntu.svg" alt="Download Ubuntu 24.04+ x64 DEB" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/latest/download/akerflux-linux-x64.rpm"><img src="docs/images/download-fedora.svg" alt="Download Fedora x64 RPM" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/latest/download/akerflux-windows-x64.zip"><img src="docs/images/download-windows.svg" alt="Download Windows x64 ZIP" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/latest/download/akerflux-linux-x64.AppImage"><img src="docs/images/download-appimage.svg" alt="Download Linux x64 AppImage for glibc 2.39 or newer" width="188"></a>
</p>

[Website](https://arconw.github.io/Akerflux/) · [All releases](https://github.com/arconw/akerflux/releases) · [Latest release notes](https://github.com/arconw/akerflux/releases/latest) · [SHA-256 checksums](https://github.com/arconw/akerflux/releases/latest/download/SHA256SUMS)

</div>

| Platform | Installation |
| --- | --- |
| Ubuntu 24.04+ x64 | `sudo apt install ./akerflux-linux-x64.deb` |
| Fedora x64 | `sudo dnf install ./akerflux-linux-x64.rpm` |
| Linux x64 AppImage (glibc 2.39+) | Run `chmod +x akerflux-linux-x64.AppImage`, then `./akerflux-linux-x64.AppImage`. Without FUSE, add `--appimage-extract-and-run`. |
| Windows x64 | Extract the archive and run `akerflux.exe`. |
| Linux x64 server (glibc 2.31+) | Run `akerflux server install HOST --from release`. |

These builds are unsigned. The Windows build supports individual agent chats. The local host API and cross-agent orchestration require Linux or macOS. Prebuilt desktop packages support API dictation. Local Whisper is available in source builds.

<details>
<summary>Build from source on Linux or macOS</summary>

Install Git and a current Rust toolchain with Cargo. Linux also needs the FreeType and Fontconfig development files.

```sh
git clone https://github.com/arconw/akerflux.git
cd akerflux
./install.sh
"$HOME/.local/bin/akerflux"
```

See the [install script](install.sh) for optional voice dependencies.

</details>

Open **Settings → Agents → Add connector**. Choose a template and use your existing ACP adapter or select **Download & Install** where available. Sign in through the agent’s CLI, or on its card for Antigravity. Click **+** beside **Threads** and choose a project folder.

## Working with agents

Akerflux talks to local adapters over the Agent Client Protocol (ACP). Each connector supplies its own models and controls. Your agent provider handles authentication and usage charges.

- **Delegate across connectors.** Ask a lead agent to split a task among subagents. Open any child chat to inspect its work. Final replies return to the lead.
- **Track work in [Issues](docs/issues.md).** You and your agents share one task list. Agents file issues, move them between statuses and reply in them. Assign an issue to a chat, answer a question with text, a file or dictation, and follow the reply back to the conversation and diff.
- **Isolate changes.** Give a subagent its own Git worktree. You can make the main checkout read-only for agents working in other worktrees.
- **Reuse a workflow.** Save project roles, groups and notes. Queue builds with `af run` so concurrent agents share a limit on heavy commands.
- **Save tokens with aliases and scripts.** Agents give short names to the paths and commands they reuse. On Unix, Akerflux checks long tool inputs using fixed rules without calling a model. It points to an existing [alias](docs/aliases.md) or, on repeated use, suggests saving one or extracting a script with arguments when only the values change.
- **Continue a conversation.** Import supported CLI sessions, fork from a completed turn or switch agents with the previous conversation as context.
- **Review changes.** Select lines in **File Diff** and choose **Ask selection** to add the path and line numbers to your prompt. Run saved commands from [Chat scripts](docs/scripts.md).
- **Customize each project.** Choose skills, MCP connections and access rules. Save recurring commands as [chat scripts](docs/scripts.md).

## Server mode

Agents run in a server, and the window shows it. Close the window and the work goes on. With the server on another machine, you can also switch your computer off and find the chats as they are later. New in 1.2; the Preview 2 builds do not include it.

```mermaid
flowchart LR
    subgraph local["One computer"]
        W1["Window"] <-->|"local socket"| S1["Server in the tray"]
        S1 <--> A1["Agents and projects"]
    end

    W2["Window on your computer"] <-->|"SSH"| S2
    Phone["Phone app (planned)"] <-.->|"home network or VPS"| S2

    subgraph remote["Another machine: laptop, home box or VPS"]
        S2["Server"] <--> A2["Agents and projects"]
    end
```

- **One computer:** nothing to set up. The window and the server talk over a private local socket.
- **Another machine:** the window connects over SSH, and Akerflux opens no network port. The window sends your actions and receives what changed.
- **Phone:** a mobile app is planned, for a server on your home network or on a VPS.
- **Several windows:** open Akerflux again, for example on another virtual desktop. Chats and settings are the same in every window; each keeps its own open chat, panels and drafts.

```sh
akerflux server install my-laptop              # copy this build to a machine with the same system
akerflux server install my-vps --from source   # or build it there (needs Rust)
akerflux window --ssh my-laptop                # open a window for it
```

Keep connections under **Settings → Servers**. Terminal commands work remotely too: `akerflux --ssh my-laptop threads list`. Server mode is built and tested on Linux. See [server mode](docs/server-mode.md).

## Control Akerflux from a terminal

On Linux and macOS, a shell script or an independent local agent can use the `akerflux` CLI to interact with the running desktop over a Unix socket. Select the same profile with `AKERFLUX_PROFILE` if you use a custom one.

```sh
akerflux --json version
akerflux --json catalog --group threads
akerflux --json threads list
```

Use the thread ID from the list in place of `42` to send a follow-up and check the queue.

```sh
akerflux --json threads send 42 "Review the latest changes. Leave the code unchanged."
akerflux --json queue list 42
```

The message starts a turn or joins the queue if the agent is busy. Read the reply with `akerflux --json threads read 42`. Agents inside Akerflux use the shorter [`af` commands and shared aliases](docs/aliases.md). The [agent skill](.agents/skills/akerflux/SKILL.md) has the rules for agents; its parts [`cli`](.agents/skills/akerflux/cli.md) and [`access`](.agents/skills/akerflux/access.md) cover event streams, workspace diffs and approvals.

Agents started by Akerflux can use the short command `af`. Run `af help` for the available commands, `af issue` for the board and `af jobs` for running and queued commands. The Agent tab shows usage limits when the connector reports them.

**Access rules.** A verified independent local agent can use non-owner operations across the selected profile. Agents launched from an Akerflux chat inherit that chat’s identity and access rules. Only the owner can issue grants or resolve approvals.

New profiles enable **Allow all** for Akerflux operations and answer harness tool permissions with **Allow once**. Change the setting under **Settings → Access → Global access rules** or for a specific project. Connector limits and explicit access rules still apply. Editing role and group models requires approval or explicit permission in the chat.

[User guide](docs/product.md) · [Architecture](docs/architecture.md) · [Report an issue](https://github.com/arconw/akerflux/issues)
