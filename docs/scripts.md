# Chat scripts

Manage scripts stores named multiline commands in the Akerflux profile. Global
scripts use `<profile>/scripts.json`. Scripts for an exact workspace use
`<profile>/p/<project>/scripts.json`, in that workspace’s mirror. Akerflux imports
an existing `<workspace>/.akerflux/scripts.json` the first time it reads that
folder’s scripts. The scripts keep their name, command, folder and launch mode.
Find them from the chat’s Run button or run one directly from Manage scripts.

The home folder is no folder scope: a script saved for `~` is global and listed
once. Scripts that earlier builds saved for `~` as a folder join the global ones
on the first read; where two differ under one name, the folder's one gets
`(home)` added to its name. A `.akerflux` folder that is a profile is never
imported as a folder store.

Agent helper scripts live in `agent-scripts/` in the project mirror. Use
`af alias --scripts-dir` to find the directory and `af alias path NAME PATH` to
share a file there. Run helpers with the connector’s shell tools. Akerflux adds
the directory to sessions that support ACP additional directories and passes it
to Antigravity via `--add-dir`.

**Run in terminal** is checked for new and existing scripts. The system terminal
opens in the workspace and stays open when the command ends. File Diff uses the
same launcher for its terminal actions.

Turn the switch off to run in the background. The panel above the chat shows
live output and can stop the run, copy its output, or add its details and output
to the chat draft. Scrolling up pauses the live view. Choose **Latest** to resume.
Long output is attached as a log file. The script list and
failure notices reopen the panel. Background runs have no standard input and
run on the server: they go on when the window closes and stop when the server
stops. The profile keeps the output logs and last-run details. A window of a
server over SSH opens **Run in terminal** scripts in its own system terminal as
`ssh -t HOST 'cd WORKSPACE && COMMAND'` (see [server-mode.md](server-mode.md)).

```mermaid
flowchart LR
    UI[Chat scripts in a window] -->|Run in terminal| Terminal[System terminal of the window's machine]
    UI -->|Background| Host[Server]
    CLI[akerflux scripts] --> Host
    Host -->|Run in terminal| HostTerminal[System terminal of the server's machine]
    Host -->|Background| Log[Output log and chat panel]
```

```sh
akerflux scripts add --name build --command 'cargo build' --no-run-in-terminal
akerflux scripts edit build --run-in-terminal
akerflux scripts run build --workspace /canonical/workspace
```

The CLI defaults to the current folder. Use `--scope` to disambiguate global
and folder names. A background launch returns its log path. Script operations
use the usual Akerflux grants and workspace approvals. A server without a
display runs background scripts; terminal scripts need a desktop there.
