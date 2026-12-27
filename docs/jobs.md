# Queue for heavy commands

Parallel agents that build and test at once run out of memory. `af run COMMAND`
waits for its turn and then runs the command with a limit of threads. `af jobs`
shows the queue. Agents read how to use it in the
[subagents skill](../.agents/skills/akerflux/subagents.md).

```mermaid
sequenceDiagram
    participant A as Agent
    participant R as af run
    participant H as Host
    A->>R: af run cargo test
    R->>H: jobs.run
    alt Free turn within 20 seconds
        H-->>R: running, threads
        R->>R: Start the command as a child process
        R-->>A: Output and exit code
        R--xH: Connection closes, the turn ends
    else Longer wait
        R-->>A: Exit code 75, the place is kept
        H->>A: Update when it is its turn, held for 2 minutes
        A->>R: The same command again
    end
```

## Rules

- **The host only hands out turns.** `af run` starts the command as its own
  child, so the sandbox, environment and Stop of the agent apply. On Linux the
  command also ends when `af run` is killed.
- **A turn is an open connection.** It ends with `af run`, however that ends.
  `af run` ends the command when its own caller is gone, so an orphan cannot
  keep a turn.
  The MCP server keeps one connection for a whole session, so it does not offer
  `jobs.run`.
- **No deadlock inside a job.** A command that a running job starts uses the
  turn of that job. It is found by the `AKERFLUX_JOB` variable or, when that got
  lost, by the parent processes of the caller. The turn lasts until all of them
  have ended. `--unless-running` ignores the programs that the caller itself
  runs in.
- **Order.** First come, first served. Commands that wait for a program and
  chats that are busy or missed their turn are passed, and keep their place.
- **Places end** with the chat, with Stop, or an hour after the last call.
- **Limits** are for the whole host, in `jobs.json` of the profile. Threads are
  set through the variables of common tools (`CARGO_BUILD_JOBS`,
  `RUST_TEST_THREADS`, `MAKEFLAGS`, `OMP_NUM_THREADS` and others). An explicit
  `-j` in the command wins. Memory is not limited.
- **Visibility.** Chats of one project see each other's commands. Others see
  only that a place is taken.

## Permission checks

The agent types the whole command after `af run`, so its permission prompt
shows it. A rule that allows every `af` command would allow every command
through `af run` too. Allow `af run cargo test` instead, for example.

## Limits of the design

A job must not wait for another chat that needs a turn itself, for example with
`af wait`. The host cannot see that dependency.
