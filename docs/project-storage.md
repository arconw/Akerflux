# Project roles, groups, notes and the `.akerflux` folder

A project has standing instructions for the subagents that work in it. Akerflux
keeps them in the profile, so nothing appears in the project by itself. The
[`roles` part of the agent skill](../.agents/skills/akerflux/roles.md) has the commands.

```mermaid
flowchart LR
    Lead[Chat that leads subagents] -- af role, af group, af note --> Profile[(Project folder in the profile)]
    User[User, project settings] --> Profile
    Repo[.akerflux in the project] --> Check{Allowed, and this text approved?}
    Profile -- permission and approved hashes --> Check
    Check -- yes, comes first --> Contents[Contents of the project]
    Check -- no --> Review[Waits in the project settings]
    Profile --> Contents
    Contents -- rules, notes, doc paths --> Child[First message of a new subagent]
    Contents -- skills --> Skills[Skills of the project's chats]
    Contents --> Guide[af skill show subagents]
```

## What there is

| | Profile, `~/.akerflux/p/NAME/` | Project, `.akerflux/` |
| --- | --- | --- |
| Roles: models in priority order, rules | `roles/ROLE.md` | `roles/ROLE.md` |
| Groups: roles, models, how they work together | `groups/GROUP.md` | `groups/GROUP.md` |
| Notes, one line each | `notes.md` | `notes.md` |
| Docs, given to subagents as paths | | `docs/*.md` |
| Skills | project settings | `skills/NAME/SKILL.md` |
| Permission and approvals | `shared.json` | never |

A role file has its models between two `---` lines, then the rules. One model
is `connector`, `model` and `effort`; several are a list, at most 10:

```text
---
models:
- codex, gpt-6.2-sol, high
- opencode, deepseek/deepseek-v4, max
---
Never push.
```

A group file has `roles: developer, reviewer` there, an optional `models:` list,
then the text. A role without models takes those of its group: the one named
with `af new ROLE --group G`, or the only group with models that has the role.
With none, the agent must ask the user. `af new ROLE` takes the first model that
is available ([model catalog](model-catalog.md)). Files are read when they are
needed, so there is nothing to reload.

Roles and groups share one set of names, and [issues](issues.md) name them as
executors. A new name of one follows into groups, categories and issues, except
into groups of `.akerflux`, which only an approved file can change. An agent
cannot remove one that is used, the user is told where it is used first.

## Who gets what

- A new subagent gets the rules of its role, the notes and the doc paths with its
  first message. A project without them adds nothing.
- An agent that works alone gets nothing extra. It meets roles and notes only in
  `af skill show subagents`.
- Chats can edit roles and groups in their own project. A top-level chat can also
  change notes. Edits to settings the user saved can require approval with
  Allow all off.
- Model lists need approval by default, including with Allow all enabled.
  **Allow for this chat** on the request grants standing permission. The same
  switch is in the chat's Permissions dialog. Subagents get their own permission.
  Use `af role set NAME --keep-models [RULES]` to edit the role's text.

## Safety

A repository can come from anybody, so `.akerflux` is data that the user checks:

- It is ignored until the user allows it for this project. Only the user can
  allow it or approve a file, also when the chat has Allow all.
- An approval holds the SHA-256 of the text that was on screen. A changed file is
  out of use until the user has seen it again. An approved file of the project
  comes before the one of the profile.
- The format has no setting for access, commands or MCP. A role with an unknown
  setting is refused.
- Links are not followed, a file has up to 64 KB, and hidden characters are
  refused.
- In the home folder `.akerflux` is the profile itself and is never read as a
  shared folder.
