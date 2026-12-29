# Akerflux: heavy and background commands

Parallel builds and test suites exhaust the memory and make tests flaky. All agents of the host share one queue, which only works when every agent uses it.

## Heavy commands take turns

Start every build, test suite or other heavy command with `af run COMMAND [ARGUMENT...]`. It waits for its turn and then runs the command in your shell, with its output and exit code.

- Leave out options like `-j`: they override the limit of threads.
- Exit code 75 means that the command has not started. The place is kept. End the turn or do other work: an update tells the chat when it is its turn, and then the same command has to be run again within 2 minutes.
- `af jobs` shows who runs and who waits for whom. `af jobs rm ID` gives up a place of yours or of your subagent.
- `af run --unless-running PROGRAM COMMAND` also waits until no program of that name runs, for example to install a program only while it is closed. The name is checked just before the start.
- A command may start other commands with `af run`: they use the same turn. Do not wait for another chat inside a job, because that chat may need the turn.

## Background jobs

`af bg COMMAND` runs any long command in the background, `af run --bg COMMAND` a heavy one when it is its turn. Both name a log file and return at once.

- End the turn after that. Do not wait or poll. `[Akerflux] Background job finished` brings the exit code and the last lines of the log, and wakes the chat. A busy chat gets it after its turn.
- `af jobs rm ID` stops a job. Stop ends all jobs of a chat without an update.
- Closing Akerflux ends all jobs. After the next start `[Akerflux] Akerflux was closed and started again` wakes the chat and lists them. Start again what you still need.
- `ended without a result` can mean that the sandbox of the agent ends all its processes with the call. Then use `af run` without `--bg`.

## With subagents

- Set the limits before you start several children: `af jobs limit 2 --threads 4` runs two commands at once with four threads each. They apply to all projects and stay until somebody changes them. The default is one at a time with all threads. Subagents cannot change them.
- Every new session is told to start heavy commands with `af run`. Add to an assignment only that options like `-j` stay out.
- A restart of Akerflux ends the jobs of a child and wakes the child itself. Do not start its work for it.
- While a job of a child is unfinished, you get no completion update from it, also when it wrote a reply, and `af wait` keeps waiting. `af ls` shows `works in the background`. The result wakes the child, and its next turn brings the update. A job that has run for 30 minutes, for example a development server, does not delay updates, and neither does a job of a child that asks for a decision.
- Only the reply of that last turn comes with the update. Tell a child that uses background jobs to put the whole result into it.
