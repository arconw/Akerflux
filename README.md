<div align="center">

<a href="https://arconw.github.io/akerflux/"><img src="ui/icons/akerflux.svg" width="104" height="104" alt="Akerflux website"></a>

<h1>Akerflux</h1>

A native desktop app for **Codex, Claude Code, OpenCode and Antigravity**, built with Rust and Slint. Split work across agents, follow each conversation and review Git changes beside the chat.

<p align="center">
  <a href="docs/images/read-receipts.png"><img src="docs/images/read-receipts.png" width="49%" alt="Codex coordinates 14 subagents alongside a Rust diff"></a>
  <a href="docs/images/receipt-review.png"><img src="docs/images/receipt-review.png" width="49%" alt="Claude Code reviews read receipts from a phone and laptop in a separate chat"></a>
</p>

<p align="center">
  <a href="https://www.youtube.com/@arco9-lab"><img src="docs/images/channel-icon.png" alt="Arco9 Lab" width="30" align="absmiddle"></a>&nbsp;
  <a href="https://www.youtube.com/@arco9-lab"><b>Arco9 Lab on YouTube</b></a>
</p>

</div>

## Download and install

<div align="center">

<p align="center">
  <a href="https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux_0.1.0-1_amd64.deb"><img src="docs/images/download-ubuntu.svg" alt="Download Ubuntu 24.04+ x64 DEB" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux-0.1.0-1.x86_64.rpm"><img src="docs/images/download-fedora.svg" alt="Download Fedora x64 RPM" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux-0.1.0-windows-x64.zip"><img src="docs/images/download-windows.svg" alt="Download Windows x64 preview ZIP" width="188"></a>
  <a href="https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/akerflux-0.1.0-x86_64.AppImage"><img src="docs/images/download-appimage.svg" alt="Download Linux x64 AppImage for glibc 2.39 or newer" width="188"></a>
</p>

[Website](https://arconw.github.io/akerflux/) · [Release notes](https://github.com/arconw/akerflux/releases/tag/v0.1.0-preview.1) · [SHA-256 checksums](https://github.com/arconw/akerflux/releases/download/v0.1.0-preview.1/SHA256SUMS)

</div>

| Platform | Installation |
| --- | --- |
| Ubuntu 24.04+ x64 | `sudo apt install ./akerflux_0.1.0-1_amd64.deb` |
| Fedora x64 | `sudo dnf install ./akerflux-0.1.0-1.x86_64.rpm` |
| Linux x64 AppImage (glibc 2.39+) | Run `chmod +x akerflux-0.1.0-x86_64.AppImage`, then `./akerflux-0.1.0-x86_64.AppImage`. Without FUSE, add `--appimage-extract-and-run`. |
| Windows x64 preview | Extract the archive and run `akerflux.exe`. |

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

Open **Settings → Agents → Add connector**. Choose a template and use your existing ACP adapter or select **Download & Install** where available. Sign in through the agent’s CLI, or on its card for Antigravity. Click **+** beside **Threads** and choose a project folder.

## Working with agents

Akerflux talks to local adapters over the Agent Client Protocol (ACP). Each connector supplies its own models and controls. Your agent provider handles authentication and usage charges.

- **Delegate across connectors.** Ask a lead agent to split a task among subagents. Open any child chat to inspect its work. Final replies return to the lead.
- **Continue a conversation.** Import supported CLI sessions, fork from a completed turn or switch agents with the previous conversation as context.
- **Review changes.** Select lines in **File Diff** and choose **Ask selection** to add the path and line numbers to your prompt. Run commands in the [workspace terminal](docs/terminal.md).
- **Customize each project.** Choose skills, MCP connections and access rules. Save recurring commands as [chat scripts](docs/scripts.md).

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

The message starts a turn or joins the queue if the agent is busy. Read the reply with `akerflux --json threads read 42`. Agents inside Akerflux use the shorter [`af` commands and shared aliases](docs/aliases.md). The [agent CLI guide](.agents/skills/akerflux/SKILL.md) covers event streams, workspace diffs and approvals.

**Access rules.** A verified independent local agent can use non-owner operations across the selected profile. Agents launched from an Akerflux chat inherit that chat’s identity and access rules. Only the owner can issue grants or resolve approvals.

New profiles enable **Allow all** for Akerflux operations. Turn it off under **Settings → Access → Global access rules** or for a specific project to apply finer rules. Each connector’s sandbox and tool permissions are separate.

[User guide](docs/product.md) · [Architecture](docs/architecture.md) · [Report an issue](https://github.com/arconw/akerflux/issues)
