# Akerflux: the user's scripts

Akerflux keeps named shell commands of the user in its profile, for every folder (`global`) or for one exact folder (`folder`). The user starts them with the Run button of a chat, and you can list, write, change and run them. They are not the helper scripts of agents (`af alias --scripts-dir`).

```sh
af scripts list                          # global and this folder, with their fields
af scripts add --name build --command 'cargo build' --description 'Compile' --no-run-in-terminal
af scripts edit build --command 'cargo build --release'
af scripts run build
af scripts remove build
```

- Add, change or remove a script when the user asks for it, not on your own.
- The default scope is `global`; `--scope folder` keeps a script to the current folder. `--scope` also tells a global and a folder script of one name apart.
- A script opens the system terminal of the user by default, where you do not see its output. `--no-run-in-terminal` (on `add` or `edit`) runs it in the background, and `run` returns the log path. A server without a desktop runs background scripts only.
- To ask for a run, run it. Where the user's rules want a decision, Akerflux asks them and the command answers that an approval is pending: end the turn or do other work, and run the same command again after the answer (`af skill show access`). The request shows the values of the fields, and an approval is for exactly those.

## Fields

A script with fields asks for values before it runs: the user fills in a form, and you pass them with `--set`. Make one when a command has a part that changes from run to run.

```sh
af scripts add --name power-mode --no-run-in-terminal \
  --command 'powerprofilesctl set {mode}' \
  --fields '[{"id":"mode","name":"Power mode","type":"select","values":["performance","balanced","power-saver"],"defaults":["balanced"]}]'
af scripts run power-mode --set mode=performance
```

| `type` | The user sees | `{id}` gives |
| --- | --- | --- |
| `text` | a text box | the text, also a number |
| `select` | a dropdown of `values` | one value; `defaults` holds one at most |
| `checkbox` with `values` | a switch for each value | each value that is on as a separate word |
| `checkbox` without | one switch | `true` or `false` |

- A field is `id`, `name` (the label), `type`, `values` and `defaults`. An `id` holds letters, digits, `_` and `-`.
- Write `{id}` where the value goes, inside quotes or outside. A value arrives as literal text: add no quoting or escaping of your own. Only the ids of the fields are replaced; `${VAR}`, `\{id}` and other braces stay.
- Never hand a value to something that reads it as code again: `eval`, `sh -c`, `ssh`, `let`, an array index. A field cannot stand in a heredoc with a quoted delimiter. A text value inside `$(( ))` or next to `-eq` and the like in `[[ ]]` must be a whole number.
- On `edit`, `--fields` replaces all of them; `--fields '[]'` removes them.
- On `run`, repeat `--set` for several values of a checkbox; `--set parts=` turns them all off. A select and a checkbox that you leave out take their defaults.
