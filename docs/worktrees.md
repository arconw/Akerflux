# Worktrees of subagents

`af new CONNECTOR "Title" --worktree NAME` gives a subagent a Git worktree and a
branch of its own, both called NAME, in `~/.akerflux/p/PROJECT/w/NAME`. The chat
still belongs to the project; its agent, terminal, Git tab and File Diff use the
worktree. The [subagent guide](../.agents/skills/akerflux/subagents.md) has the
commands, and the user has the Worktrees tab in the project settings.

```mermaid
flowchart TD
    New[af new --worktree NAME] --> Record[(worktrees.json)] --> Add[git worktree add -b NAME]
    Deleted[Chat deleted, or every hour] --> Known{Made by Akerflux and still in this repository?}
    Known -- no --> Leave[Leave it]
    Known -- yes --> Chat{Chat deleted?}
    Chat -- no --> Leave
    Chat -- yes --> Safe{Merged, no changed files, no program in it?}
    Safe -- yes --> Remove[Remove worktree and branch]
    Safe -- no --> List[Stays in the list]
    List --> User[User accepts the loss shown] --> Same{Still the same state?}
    Same -- yes --> Remove
    Same -- no --> List
```

## Safety

- Akerflux acts on its own records only. It never scans for worktrees, never
  runs `git worktree prune`, and never uses a branch or folder that existed.
- Merged means that the branch it started from, the branch of the project folder
  or an upstream of these has every commit. A squashed or rebased merge does not
  count, so the user decides about it.
- Git removes the worktree without `--force`, except when the user accepted the
  loss. That answer covers the exact commits and list of changed files shown.
- Files that Git ignores go with a removed worktree.
- Only Linux tells whether a program works in the folder.

## Old build folders

Build folders take most of the space, so an old worktree can stay while these go.
`af worktree clean` and the Worktrees tab list them first and delete them only on
request. A build folder is known by its content, not by its name: a valid
`CACHEDIR.TAG`, everything in it ignored by Git, no repository inside, and no
change for 14 days. Only worktrees made by Akerflux are searched, and links are
not followed.
