# Running indicator

The chat says what the running turn does. An activity is named only when the adapter reported it or a command is unmistakable; otherwise the phrase is neutral. Code: `src/app/controller/activity.rs`, phrases in `design/src/pages/issues/issue-48-working-phrases.html`.

- Signals: thought and reply chunks (5 s), open tool calls (their ACP `kind`, tool name and command), a finished call for 2 s.
- A subagent's updates inside the parent's session do not count as the parent's work.
- Commands: tests, build or `af wait` only when every command in the line that does something is one. Heredocs and `$(…)` stay plain commands.

## What each adapter can show

Checked on 2026-12-29 with claude-agent-acp 0.120.1, codex-acp 2.18.0, OpenCode 2.7.0 and Antigravity 1.6.2.

| Activity | Claude Code | Codex | OpenCode | Antigravity |
| --- | --- | --- | --- | --- |
| Thinking | no: none seen in any session | reasoning summaries | yes | yes, in whole blocks |
| Writing | yes | yes | yes | yes |
| Reading, searching | yes; by shell it is a command | yes, from parsed commands | yes | yes; no search tool seen |
| Editing | yes | patches; by shell it is a command | yes | yes |
| Command, tests, build | yes | yes | yes | yes |
| Network tools | yes | web search | yes | yes |
| Waiting for subagents | while the subagent tool runs | its wait tool | while the subagent sends updates | only the moment it starts one |
| Compacting | yes | yes | yes | only a manual one; it reports nothing |

A background subagent or command leaves no open call, so it is not shown.
