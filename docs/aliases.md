# Short commands and shared aliases

Agents call Akerflux as `af`. The host keeps a link to its own binary in
`~/.akerflux/bin` and puts that folder first in the PATH of every adapter.
`install.sh` adds the same link to `~/.local/bin` for shells that reset PATH.
`af new`, `ls`, `send`, `read`, `wait`, `stop` and `rm` combine catalog
operations and print compact lines. They have no authority of their own.

Agents of one project share short names for paths and command texts. The [agent skill](../.agents/skills/akerflux/SKILL.md) starts with them. It tells
agents to read them before they search for anything, and to save on their own
what they would repeat, as an alias, a script or a proposed line for the project
instructions. The first message of a session lists the aliases that its chat
sees (see [agent-skill.md](agent-skill.md)).

On Unix, the host also hints when an agent uses a long command or path that
matches a visible alias or repeats a long operation. `af alias save NAME`
saves the suggested body. When only values change, the hint suggests a script
with arguments.

```mermaid
flowchart LR
    A[af alias] --> Host{Path outside the project?}
    Host -- no --> Store[(Project folder in the profile)]
    Host -- yes --> Ask[User approves name, path and readers] --> Store
    Store --> View[Aliases that one chat sees now]
    Chat[Parent and project of each chat] --> View
    View --> Links[One link folder for each chat]
    View --> List[af alias]
    Store --> Settings[Project settings, Aliases]
```

## Who sees an alias

The chat that adds an alias picks the whole project (the default), its own
subagents, or named chats. This is checked against the current place of each
chat, so dragging a chat to another parent or project changes what it sees at
once. If a move gives a chat two aliases of one name, its own comes first, then
one for named chats, its parent's, and the project's.

## Safety

- **Commands never run by name.** An agent's permission checks and the user see
  only what the agent types. `af alias` therefore prints a command with a leading
  `$ `, which also breaks `$(af alias NAME)`. To let agents run stored commands,
  use [chat scripts](scripts.md): they have their own permission.
- **Paths lead only to known places.** A file tool may check the link and not its
  target. A link can point into the project or a Git worktree of its repository.
  Any other target needs approval of the exact name, path and readers, unless
  the chat's permissions allow `aliases.set`. The host resolves the target once,
  when the alias is set.
- **A suggested replacement needs confirmation.** The agent sees the alias
  body and owner before it confirms. Replacement keeps the owner and readers
  and sends the owner the change.
- Hidden characters are refused in values. The user sees all aliases in the
  project settings and deletes one or all of them there.

## Storage

Nothing is written into the project folder. The profile has one folder for each
project, named after it (`src/project_folders.rs`):

```text
~/.akerflux/
  bin/af                 link to the application
  p/app/                 state of the project "app"
    project.json         the project path; a second "app" becomes app-2
    aliases.json         aliases of this project
    roles/, notes.md     see project-storage.md
    w/, worktrees.json   see worktrees.md
    48/spec.md           links that chat 48 sees
```

So a cloned repository cannot bring aliases or links of its own, and personal
paths cannot be committed. Link folders are read-only, because an editor that
saves by renaming would replace a link with a copy.

A setup for subagents is a [role](project-storage.md). Aliases for agents from
older versions become roles without rules at the start of the application. A role
that has the name already stays, and a second setup under one name gets a number.

Aliases do not expire and survive a restart. `af alias rm --all` removes the
aliases of the calling chat and of deleted chats, so no agent can take names
away from the others. The user clears a whole project with Delete all in the
project settings, or with `akerflux alias rm --all` in the project folder.
