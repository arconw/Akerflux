# Issues

A task list that the user and the agents of a project share: the **Issues** tab,
the short `af issue` commands, and plain files.

```mermaid
flowchart LR
    User[User: Issues tab, project settings] --> Store
    Lead[Chats of the project] -- af issue --> Rule{Set by the user by hand?}
    Rule -- no, or Allow all is on --> Store
    Rule -- yes --> Ask[User approves] --> Store
    Sub[Subagent] -- reads, replies in its own issue --> Store
    Store[IssueStore] --> Files[(Profile, or a folder in the project)]
    Files --> Tab[List by status]
    Files --> List[af issue]
```

The tab appears with the first issue that an agent creates, or with the switch in
the project settings. An agent that works alone keeps its tasks as issues when it
gets more than two, without asking. When the user does not want them, it runs
`af issue off`, and every later agent of the project works without them. Without
issues nothing is read. An open tab looks for changed files once a second, so
edits from outside show up too.

## Files

`~/.akerflux/p/NAME/issues.json` has the switch, the folder, and what the user
set by hand. The issues are in `issues/` next to it, or in the folder of the
project that the user chose, for example to track them in Git.
A change of the folder moves the issues, unless the new folder has some already.

```
issues/
  board.json          statuses in order, categories, the mark, executors by category
  12/
    issue.md          title, status, category, waiting and executors between `---`,
                      then the text
    replies.jsonl     replies and moves, one per line, only appended
    files/image-1.png pasted pictures and reply attachments
```

Links in the text that start with `files/` are in the folder of the issue. Other
relative links start at the project, and files outside it have absolute paths.
Unknown keys in `issue.md`, with their lists and comments, and in `board.json`
stay, so a later version can add to both. Links to other places in the file
system are not followed.

The default statuses are To do, In progress, Test, Done and Archive (folded). An
issue can also carry the mark "Waiting for you". `af issue reply --ask` sets
it, and an answer from the user clears it. Agent replies keep it visible.

`af issue reply --commit HASH` accepts a commit hash in the project's Git
repository. Refer to an Akerflux issue by name and number in commit messages.
GitHub uses `Closes #N` for its own issues.

## Executors

An issue can name the [roles and groups](project-storage.md) that work on it:

```yaml
executors:
  - pair
  - developer: "Only texts or docs change"
```

The first entry without a condition is the default. An entry with one is taken
when it holds, and a further one without is for when the default cannot work. An
issue without a list has that of its category, the two are never mixed.

```mermaid
flowchart LR
    Agent[Agent starts an issue] --> Own{List of the issue?}
    Own -- yes --> Read[Reads the conditions and decides]
    Own -- no --> Category{List of the category?}
    Category -- yes --> Read
    Category -- no --> Ask[Asks the user once, keeps the answer] --> Read
    Read --> New[af new ROLE]
```

Akerflux does not evaluate conditions and starts nobody. A renamed role or group
keeps its place. A name that nothing has any more stays in the list and is shown
as missing.

## The user replies or moves an issue

The reply composer accepts files, clipboard images and dictation. Reply
attachments are stored with the issue. `af issue read` lists their paths.

The chat that works on the issue is woken with what changed
(`src/app/controller/issues.rs`). It is the first of these that still exists in
the project:

1. while the issue waits for the user, the chat that asked;
2. the chat that the issue was given to last, or that a reply named as the one
   that did the work;
3. the last chat that replied or moved it.

A busy chat gets the update after its turn, several changes together. A chat that
the user stopped wakes up as with a typed message, but not for changes from
before the stop: they come with the next update. If messages of the
user are still in its queue, the update waits until the user goes on with them.
An issue that no agent touched wakes nobody, and neither do changes by agents.
Updates are not saved: after a restart the issue itself has the reply and the
move.

## Who can do what

| | Read | Reply | Create, move | Statuses, folder, executors | Change text | Rename, delete |
| --- | --- | --- | --- | --- | --- | --- |
| User | yes | yes | yes | yes | yes | yes |
| Chat of the project | yes | yes | yes | yes, asks if the user set it | no | a fresh issue that chat created |
| Subagent | yes | in an issue given to it with `--chat` | no | no | no | no |

A chat can correct an issue it created with `af issue rename NUMBER "TITLE"`
or `af issue delete NUMBER` while the issue is untouched and has no replies
or attachments.

An own list of an issue would replace what the user chose for its category, so
that needs the same approval.

The [`issues` part of the agent skill](../.agents/skills/akerflux/issues.md)
tells agents how to work with issues. A chat gets it before its first command
that changes an issue.
