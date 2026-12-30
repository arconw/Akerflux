# The agent skill and its parts

Agents learn Akerflux from one skill, kept in
[`.agents/skills/akerflux`](../.agents/skills/akerflux/SKILL.md) and built into
the program. `SKILL.md` is a short page for every chat: aliases first, then the
rules that always hold, then a table of parts. A part has the rules for some
commands: `jobs`, `issues`, `subagents`, `updates`, `roles`, `worktrees`,
`peers`, `scripts`, `cli`, `access`. `af skill show` prints the page and
`af skill show PART` one part, also without a host.

Text can only ask an agent to read first. Three things do not depend on that:

```mermaid
flowchart LR
    Start[New session] -->|first message| Hint[Core rules and the aliases of the project]
    Agent -->|af skill show PART| Host[Host notes: this chat has read PART]
    Agent -->|first command a part covers| Gate{Read?}
    Gate -->|yes| Run[The command runs]
    Gate -->|no| Text[Not run. The part is printed and counts as read]
    Text -->|same command again| Run
```

- **The first message** of a session carries the core rules, among them that
  the user's scripts can be listed, written and run, and the list of
  aliases that its chat sees, at most 30 with long values cut, or says that the
  project has none yet.
- **The host hands a part over.** A chat that starts a command without having
  read its part in this session gets the part as the error of that command
  (`invalid_state`, exit 5), and the same command works the next time. Only
  commands that change something are held: creating a subagent (`subagents`,
  with `--worktree` also `worktrees`), writing to or stopping a child that has
  worked already (`updates`), roles, groups and notes (`roles`), worktrees (`worktrees`),
  issues (`issues`), adding, changing, removing or running a chat script
  (`scripts`), and a message or subscription to a chat that is not a
  child (`peers`). The table is `required` in `src/skill_parts.rs`.
- **MCP** callers get the same refusal, and read a part with `skills.show`,
  `name` `akerflux` and `part`.

What a chat has read is kept in memory for its session; a new session starts
without it. `AKERFLUX_NO_SKILL_PARTS=1` in the environment of a host turns the
handing over off, for tests of other things. `akerflux skill install` writes only `SKILL.md` into a project: the
parts stay in the program, so they always match it.
