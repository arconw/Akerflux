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
    Files --> Tab[List by status and category]
    Files --> List[af issue]
```

The tab appears with the first issue that an agent creates, or with the switch in
the project settings. An agent that works alone offers issues when it gets more
than two tasks. After a no it runs `af issue off`, which tells every later agent
of the project not to offer them again. Without issues nothing is read. An open tab looks for changed
files once a second, so edits from outside show up too.

## Files

`~/.akerflux/p/NAME/issues.json` has the switch, the folder, and what the user
set by hand. The issues are in `issues/` next to it, or in the folder of the
project that the user chose, for example to track them in Git.
A change of the folder moves the issues, unless the new folder has some already.

```
issues/
  board.json          statuses in order, categories, the mark
  12/
    issue.md          title, status, category and waiting between `---`, then the text
    replies.jsonl     replies and moves, one per line, only appended
    files/image-1.png pasted pictures
```

Links in the text that start with `files/` are in the folder of the issue. Other
relative links start at the project, and files outside it have absolute paths.
Unknown keys in `issue.md`, with their lists and comments, and in `board.json`
stay, so a later version can add to both. Links to other places in the file
system are not followed.

The default statuses are To do, In progress, Test, Done and Archive (folded). An
issue can also carry the mark "Waiting for you": `af issue reply --ask` sets it
and the answer of the user clears it.

## Who can do what

| | Read | Reply | Create, move | Statuses, folder | Text, delete |
| --- | --- | --- | --- | --- | --- |
| User | yes | yes | yes | yes | yes |
| Chat of the project | yes | yes | yes | yes, asks if the user set it | no |
| Subagent | yes | in an issue given to it with `--chat` | no | no | no |

The [agent skill](../.agents/skills/akerflux/subagents.md) tells agents how to
work with issues.
