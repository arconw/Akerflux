# Akerflux subagents

Subagents are Akerflux chats that you create and brief; they can run on different ACP connectors. Use this workflow only when the user asks for subagents or accepts your suggestion to use them; for large tasks, suggest them first.

The general skill, `af skill show`, has what every chat needs, with or without subagents. This part is the workflow. Read each of the others with `af skill show PART` before the first command it covers; such a command, started without it, does not run and prints the part instead.

| Part | Read it before you |
| --- | --- |
| `updates` | wait for, read, answer, stop or delete a child, or hand out a large batch of work (usage limits) |
| `roles` | save or change a role, a group or a note |
| `worktrees` | give a child a worktree of its own |
| `issues` | keep the tasks as issues, or start one |
| `jobs` | let children build, test or run something in the background |
| `peers` | let children talk to each other, or write to a chat that is not your child |

## 1. Decide the setup, never the models

Do not interview the user. Carry forward what they said and decide the rest yourself: how many developers, parallel or sequential work, which task each role owns, and who reviews, you or a separate reviewer child. Developers never review their own work.

- Models come from the user: the roles and groups of the project (`af role`, `af group`, and the list below this guide), or what the user named for this task. Create the children as soon as the roles you need have models.
- When a role is missing or has no models, do not choose any and do not ask a list of questions. Write one line, such as "Please fill in the roles and groups: which model does what", with the link `[Set up roles](akerflux-settings:roles)`, which opens the roles and groups in the project settings. Go on when the user has filled them in.

## 2. Find exact model IDs

Akerflux keeps a catalog of the models of each enabled connector, read without a prompt and refreshed about once an hour.

- `af models` lists the connectors and how old each list is. `af models CONNECTOR` prints one line for each model: ID, name, efforts and other options, with `*` for what a new session takes. `af models CONNECTOR MODEL` shows one model, `af models CONNECTOR WORD` searches, and `af models opencode/PROVIDER` narrows a connector with providers.
- Match loosely named models such as "deepseek 1017" against those IDs. Some models have no effort option, and without `--effort` a session may start at its lowest level.
- Look in the list first. Run `af models refresh CONNECTOR`, or `af models refresh CONNECTOR/PROVIDER` for a connector with providers, only when the model you want is not listed for that connector or provider, for example after the user signed in or updated a connector. Do not refresh when the model is listed, or to check whether it works. A refresh reads the whole connector and reports that provider; a failed one keeps the last list and says how old it is.
- If `af models` says the server runs an older Akerflux and has to be restarted, tell the user and do not restart it yourself. `af new ROLE` still starts the role's one model there.

## 3. Create and brief

Follow the user's orchestration; if none was given, choose one (for implementation work, developer → reviewer → developer is one option).

```sh
af new CONNECTOR "Role" --model MODEL --effort EFFORT "Assignment"
af new ROLE "Title" "Assignment"        # a role of the project fills in the setup
```

- `CONNECTOR` is a connector ID, its unique beginning, a name, or a project role. Text is one quoted argument, `-f FILE`, or `-` for standard input. Add `--json` for JSON.
- Always pass `--model` with `--effort` when the model offers effort and `--model` alone when it does not. When several children share a setup that the user named, offer to save it as a project role (`af skill show roles`); they are then created with `af new NAME "Role" "Assignment"`. A setup for subagents is a role, not an alias.
- `af new` waits until the session took the model and effort, sends the assignment and prints ID, state, connector, model, effort and title. Check the printed model and effort. If the setup fails, it says why and leaves no subagent behind. If a model is rejected, the error lists the available IDs; confirm any change with the user.
- An assignment is self-contained; send only the context that role needs. Children get the aliases, notes and rules of the project by themselves, so share long paths and commands as aliases instead of repeating them. `--for children` shows an alias only to your own subagents, at any time.
- Depth is at most 1: children cannot create their own subagents (enforced in `create_subagent`). The parent keeps orchestration; never delegate orchestration to a child.

## 4. Run the work

1. After sending assignments you may end your turn and continue when woken automatically, or block inside the turn with `af wait ID... --timeout SECONDS`; it returns when no listed child is running, cancelling or working in the background, and exits non-zero on timeout with current states. Do not poll or run `watch` loops.
2. Take results from the reply in the completion update. Read and review each result, then send fixes to the same child. Only report back when the orchestrated work is done or a decision from the user is genuinely needed.
3. For follow-ups of the same task, send another prompt to the same child. Do not give a child a different topic: it keeps one topic (its assignment plus fixes and follow-ups of that same work), so create a new subagent for additional work. There is no operation to change an existing child's model or effort, so create a new child instead.
4. Save what a child worked out and the next one needs: a path or command as an alias, a fact as a note.
5. Capture the results you need in the parent chat and delete the children with `af rm ID...` when the work completes or is abandoned. Use `af ls` to check for leftovers.

Stopping the parent cancels only the parent's current turn. Its children keep running, and their updates remain in the parent's paused queue until an explicit send resumes dispatch.

## Commands for children

`af help` has the syntax.

- `af ls` lists them: ID, state, connector, model, effort, title. `af send ID TEXT` delegates and prints `started`, or `queued` with the queue entry.
- `af edit ID ENTRY TEXT` replaces a message you sent to your own child while it is still queued. A delivered message cannot be edited.
- `af send ID TEXT --replace` drops your own messages still queued in that child. Use it when a newer instruction makes them outdated.
- A busy child gets your message in its running turn when its current tool call ends, without being stopped. `af send ID TEXT --after-turn` keeps it until the turn ends, for work that is to follow. `--urgent` delivers it right away, ahead of the queue (`steering`), or queues it first when that cannot be done. Where the connector does not steer, or "Steer running turns" is off (only the user changes it), messages just wait for the turn to end.
- A report that a child waits for a decision, failed or disconnected also reaches your running turn at once. Other reports wait until your turn ends.
- `af read ID` prints the last reply. `af read ID --list` prints the last 20 messages (number, type, author, first line), `--all` adds older ones and tool calls. `af read ID NUMBER` prints one message in full.
- `af limits` shows how much of its subscription each connector of your children has used and when a limit resets.
- `af stop ID...` cancels the active turn of each child and stops the processes that child started, including detached ones on Linux. Stopping an idle child ends what its earlier turns left running. Children keep their session and transcript, and a later message continues them.
- `af stop --all` cancels covered running subchats. A top-level chat has standing authority over same-directory subchats and subchats in descendant workspaces. A subchat has standing authority over subchats in its descendant workspaces. An exact approval can cover another target. Bulk stop skips idle, cancelling and uncovered chats. Stop an uncovered one by ID to request approval. With `--json`, `subagents stop` returns a result for each stop, also when one fails to save. The user's Stop all action covers only direct children. Attribution distinguishes stops by `user` and `agent`.
