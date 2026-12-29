# Heavy commands and background jobs

Parallel agents that build and test at once run out of memory. `af run COMMAND`
waits for its turn and then runs the command with a limit of threads. `af jobs`
shows the queue. Agents read how to use it in the
[`jobs` part of the agent skill](../.agents/skills/akerflux/jobs.md).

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

## Background jobs

`af bg COMMAND` and `af run --bg COMMAND` return at once. A detached copy of
`af` waits for the turn, runs the command and reports the result.

```mermaid
flowchart LR
    A[af bg] -->|fork, own session| S[Detached af]
    S -->|output| L[(Log file)]
    S <-->|turn, still wanted?| H[Host]
    S --> C[Command in its own process group]
    H -->|exit code, end of the log| W[Update wakes the chat]
    X[Stop, af jobs rm, host ends] --> H
```

- The command keeps the environment and the sandbox of the agent. A sandbox
  that ends its processes with the call also ends the job. The agent is told.
- The detached `af` asks the host several times a second whether the job is
  still wanted. If not, or if the host is gone, it ends the process group.
- It closes the files that it inherited, so a job never holds a lock or a pipe
  of the shell that started it.
- `af run COMMAND &` ends together with the shell that started it. Use `--bg`
  instead.
- `af bg` takes no turn. An `af run` inside it does.
- An idle chat is woken, a busy one gets the update after its turn.
- The parent of a subagent gets no completion update while a job of the
  subagent is unfinished, also when the turn ended with a reply. The update
  comes after the turn that the result starts, or when the job has run for 30
  minutes, for example a development server. A question of the subagent is
  reported at once. See
  [Subagents](architecture.md#subagents).
- The log is a private file in the temporary folder and is not deleted.

## After a restart

Background work ends when Akerflux closes. This is a stopgap until a server
keeps sessions and jobs running: `src/app/controller/interrupted.rs` can then go.

```mermaid
flowchart LR
    J[Unfinished jobs, kept places, undelivered results] --> F[(background-work.json)]
    C[Commands that idle agents run themselves] -->|after a turn, then every 10 s| F
    F -->|next start| Q{Chat was in a turn?}
    Q -- no --> W[Wake it]
    Q -- yes --> P[Wait in its paused queue]
```

- The file is always up to date, because the app can also be killed.
- Commands of an agent are the processes under its adapter since the first tool
  call. Without a shell among them they count only for Codex: elsewhere they are
  language servers. Work inside the agent without a process is not seen.
- A development server also counts, so its chat is woken after each restart.
- A chat that the user stopped is not told.

## Permission checks

The agent types the whole command after `af run`, so its permission prompt
shows it. The same goes for `af bg`. A rule that allows every `af` command
would allow any command through these two. Allow `af run cargo test` instead,
for example.

## Limits of the design

A job must not wait for another chat that needs a turn itself, for example with
`af wait`. The host cannot see that dependency.
