# Worktrees of subagents

`af new CONNECTOR "Title" --worktree NAME` gives a subagent a Git worktree and a
branch of its own, both called NAME, in `~/.akerflux/p/PROJECT/w/NAME`. The chat
still belongs to the project; its agent, scripts, Git tab and File Diff use the
worktree. The [`worktrees` part of the agent skill](../.agents/skills/akerflux/worktrees.md) has the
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

## Read-only main checkout

The user answers once for each project whether agents in worktrees may write to
the main checkout. The orchestrating agent asks before the first worktree and
saves the answer with `af worktree protect on|off`. It is kept in the profile and
can be changed in the Worktrees tab. An agent can turn the protection on, and
only the user can turn it off again. Agents without a worktree are never affected.

With the protection, the adapter of such an agent starts through
[bubblewrap](https://github.com/containers/bubblewrap)
(`src/main_checkout.rs`). It and everything it starts see the files of the main
checkout as a read-only mount, and no process in there can undo this.

- `.git` stays writable, because commits in a worktree go there. An agent can
  still move branches.
- SSH can use the system client configuration in an unprivileged user
  namespace. Bubblewrap mounts read-only copies of root-owned client files
  from the standard SSH configuration directory and Fedora's policy include.
- `sudo` does not work in such an agent.
- It stops mistakes. An agent that asks a service outside, such as Docker or
  `systemd-run`, to write for it is not stopped.
- If it cannot be enforced (no Linux, no bubblewrap, or the home folder is inside
  the checkout), the agent does not start and the chat says why.
- A change counts from the next start of an agent.

## Old build folders

Build folders take most of the space, so an old worktree can stay while these go.
`af worktree clean` and the Worktrees tab list them first and delete them only on
request. A build folder is known by its content, not by its name: a valid
`CACHEDIR.TAG`, everything in it ignored by Git, no repository inside, and no
change for 14 days. Only worktrees made by Akerflux are searched, and links are
not followed.
