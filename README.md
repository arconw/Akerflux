# Akerflux

A native desktop app for **Codex, Claude Code and OpenCode**, built with Rust and Slint. Split work across agents, follow each conversation and review Git changes beside the chat.

![Codex delegates a Cryonet review across agents. Claude Code checks whether a late delivery receipt can override a read receipt.](docs/images/subagents.gif)

## Download and install

[Website](https://arconw.github.io/akerflux/) · [Release notes](https://github.com/arconw/akerflux/releases/tag/v0.1.0-preview.1) · [SHA-256 checksums](https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/SHA256SUMS)

| Platform | Package | Installation |
| --- | --- | --- |
| Ubuntu 24.04+ x64 | [DEB](https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux_0.1.0-1_amd64.deb) | `sudo apt install ./akerflux_0.1.0-1_amd64.deb` |
| Fedora x64 | [RPM](https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux-0.1.0-1.x86_64.rpm) | `sudo dnf install ./akerflux-0.1.0-1.x86_64.rpm` |
| Windows x64 | [ZIP · Preview](https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux-0.1.0-windows-x64.zip) | Extract the archive and run `akerflux.exe`. |

These preview builds are unsigned. The Windows preview is for individual agent chats. The local host API and cross-agent orchestration require Linux or macOS. Prebuilt packages support API dictation and omit local Whisper.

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

Open **Settings → Agents → Add connector**. Choose a template and use your existing ACP adapter or select **Download & Install** where available. Sign in through the agent’s CLI. Click **+** beside **Threads** and choose a project folder.

## Working with agents

Akerflux talks to local adapters over the Agent Client Protocol (ACP). Each connector supplies its own models and controls. Your agent provider handles authentication and usage charges.

- **Delegate across connectors.** Ask a lead agent to split a task among subagents. Open any child chat to inspect its work. Final replies return to the lead.
- **Continue a conversation.** Import supported CLI sessions, fork from a completed turn or switch agents with the previous conversation as context.
- **Review changes.** Select lines in **File Diff** and choose **Ask selection** to add the path and line numbers to your prompt. Run commands in the [workspace terminal](docs/terminal.md).
- **Customize each project.** Choose skills, MCP connections and access rules. Save recurring commands as [chat scripts](docs/scripts.md).

The screenshots and GIF use prepared conversations and a Rust prototype for Cryonet’s message receipts.

![Cryonet review with 14 subagents and the Rust changes beside the lead chat](docs/images/read-receipts.png)

<details>
<summary>Follow the receipt order review in Claude Code</summary>

![The subagent checks why a late laptop delivery receipt should leave the phone’s read status intact](docs/images/receipt-review.png)

</details>

## Control Akerflux from a terminal

On Linux and macOS, a shell script or an independent local agent can use the `akerflux` CLI to interact with the running desktop over a Unix socket. Select the same profile with `AKERFLUX_PROFILE` if you use a custom one.

```sh
akerflux --json version
akerflux --json catalog --group threads
akerflux --json threads list
```

Choose the target thread’s numeric ID from the list. For example, if the Cryonet review is thread 42, send a follow-up and check its queue.

```sh
akerflux --json threads send 42 "Trace the late delivery receipt. Leave the code unchanged."
akerflux --json queue list 42
```

The message starts a turn or joins the queue if the agent is busy. Read the reply with `akerflux --json threads read 42`. The [agent CLI guide](.agents/skills/akerflux/SKILL.md) covers event streams, workspace diffs and approvals.

**Access rules.** A verified independent local agent can use non-owner operations across the selected profile. Agents launched from an Akerflux chat inherit that chat’s identity and access rules. Only the owner can issue grants or resolve approvals.

New profiles enable **Allow all** for Akerflux operations. Turn it off under **Settings → Access → Global access rules** or for a specific project to apply finer rules. Each connector’s sandbox and tool permissions are separate.

[User guide](docs/product.md) · [Architecture](docs/architecture.md) · [Report an issue](https://github.com/arconw/akerflux/issues)
