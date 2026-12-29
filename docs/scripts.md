# Chat scripts

Manage scripts stores named multiline commands globally in `<profile>/scripts.json`
or for an exact workspace in `<workspace>/.akerflux/scripts.json`. Find scripts
from the chat’s Run button or run one directly from Manage scripts.

**Run in terminal** is checked for new and existing scripts. The system terminal
opens in the workspace and stays open when the command ends. File Diff uses the
same launcher for its terminal actions.

Turn the checkbox off to run in the background. The panel above the chat shows
live output and can stop the run, copy its output, or add its details and output
to the chat draft. Scrolling up pauses the live view. Choose **Latest** to resume.
Long output is attached as a log file. The script list and
failure notices reopen the panel. Background runs have no standard input and
stop when Akerflux quits. The profile keeps the output logs and last-run details.

```mermaid
flowchart LR
    UI[Chat scripts] --> Host[Desktop host]
    CLI[akerflux scripts] --> Host
    Host -->|Run in terminal| Terminal[System terminal]
    Host -->|Background| Log[Output log and chat panel]
```

```sh
akerflux scripts add --name build --command 'cargo build' --no-run-in-terminal
akerflux scripts edit build --run-in-terminal
akerflux scripts run build --workspace /canonical/workspace
```

The CLI defaults to the current folder. Use `--scope` to disambiguate global
and folder names. A background launch returns its log path. Script operations
use the usual Akerflux grants and workspace approvals. Running requires the
desktop host.
