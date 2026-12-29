# Akerflux: issues

`af issue` lists the issues of the project by status (`--all` with the folded ones); the user sees the same list in the Issues tab. `af help` has every command.

`af issue subscribe` wakes this chat with changes by the user or other chats in its project, batched while it is busy and kept across restarts. Stop with `af issue unsubscribe`.

```sh
af issue new "Title" "Text" --category Parser
af issue move 12 "In progress"
af issue reply 12 --commit HASH "What changed and how it was checked"
af issue reply 12 --ask "A question to the user"
```

`af main subscribe` wakes this chat when its local `origin/main` moves after a push, a fetch, or another Git action. `af main push` attributes a push to your chat so it can be filtered. Use `af main unsubscribe` to stop updates.

## Whether to use them

- When a chat that is not a subagent gets more than two tasks, keep them as issues without asking. The first `af issue new` turns the tab on.
- If the user does not want them, run `af issue off`. Turned off means that: work without them until the user asks for issues.
- Use issues for orchestrated work with several tasks, unless they are turned off.
- Issues live in the Akerflux profile. Use a folder in the project only when the user wants that: `af issue on --folder FOLDER` keeps them there and moves the present ones.

## Working on one

- "To do" is not an order. Start an issue when the user says so. The user can also name a category to start all of its issues.
- Before you start an issue, look at `af issue who NUMBER` (`--category NAME` for all of one). If it names roles or groups, the user wants subagents for it: follow `af skill show subagents`. If nobody was chosen, do not ask: work on it yourself, or with subagents when the user asked for them. When the user names who works on a category or an issue, keep it with `af issue who --category NAME ROLE` or `af issue who NUMBER ROLE`.
- Keep statuses current yourself: move an issue when work on it starts, goes to a test, or ends.
- The text of an issue belongs to the user. Put results and questions in replies. An answer from the user clears the waiting mark. `af issue rename` and `af issue delete` are only for an untouched issue that this chat created.
- Use the hash of a commit in the project when replying with `--commit`. In commit messages, write “Akerflux issue N”. Reserve `Closes #N` and other closing keywords for GitHub issues.
- Statuses and categories are yours to shape for the work (`af issue board`, `-f FILE` changes them). `af issue board` and `af issue who` say what the user set by hand. Change that, or the folder the user chose, only when the work needs it, and say so in your reply.
- `[Akerflux] The user changed an issue` wakes you when the user replies in an issue or moves it: the chat that asked with `--ask`, else the one that the issue was given to with `--chat`, else the last one that wrote in it. The lines after `>` are the words of the user. Do what they ask, or what the rule of the new status says, and reply in the issue. A move needs no answer by itself.
- A subagent reads all issues and replies in the ones it was given, but cannot create or move them.

## With subagents

```sh
af issue move 12 "In progress" --chat 48   # chat 48 does the work
af issue reply 12 --chat 48 --commit HASH "What changed and how it was checked"
af issue who --category Parser pair developer="Only texts or docs change"
```

- Give an issue to the child that works on it with `--chat`; the child can then reply in it. Moving it stays your task.
- `af issue who NUMBER` names the roles and groups that the user wants for it. Where a role is missing or has no models, ask the user to fill it in: `[Set up roles](akerflux-settings:roles)`.
- The first name without a condition is the default. `NAME="CONDITION"` is for when the condition holds: read the issue and decide yourself, the first match wins. A further name without a condition is for when the default cannot work, for example because of a usage limit. The call replaces the whole list, and `--clear` removes it.
- Akerflux starts nobody: create each child with `af new ROLE "Title" "Assignment"` and follow the text of the group.
