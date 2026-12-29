# Model catalog

Akerflux keeps a list of the models, efforts and options of each enabled
connector, so that agents and the user choose from real IDs instead of trying.
`src/model_catalog.rs` reads and keeps it, `models.list` and `models.refresh`
serve it, and `af models` prints it.

```mermaid
flowchart LR
    Triggers[af models, hourly check, sign-in, adapter update, failed start] --> Stale{Stale?}
    Refresh[af models refresh, refresh button] --> Read
    Stale -- yes --> Read{Connector}
    Stale -- no --> List[List with its age]
    Read -- Antigravity --> Command[agy models]
    Read -- others --> ACP[Short-lived adapter: session without a prompt, each model chosen once, session deleted]
    Command --> Done{Read?}
    ACP --> Done
    Done -- yes --> Replace[Replace the list]
    Done -- no --> Keep[Keep the last list, note the failure]
    Replace --> File[(models.json in the profile)]
    Keep --> File
    File --> List
```

## Reading

| Connector | Source | What is left behind |
| --- | --- | --- |
| Codex | ACP session with `_meta.codex.ephemeral` | Nothing |
| Claude Code | ACP session in `model-catalog/` of the profile | Nothing in the user's projects |
| OpenCode | ACP session, then `session/delete` | Nothing. Providers come from `provider/model` IDs |
| Antigravity | `agy models`, `ID<TAB>Name (Effort)` lines | Nothing. An ACP session would leave a saved conversation |

Each connector starts with its own command and Env in the folder
`model-catalog/` of the profile, on a thread of its own. Reads never wait for
it: the old list stays in use while a new one is read.

## When a list changes

- A list is stale after an hour, when the command, arguments or Env of its
  connector changed, after a sign-in, after Akerflux installed or updated its
  adapter, and after a start that failed because a model or effort was not
  offered. The server and the desktop check every 30 seconds and read stale
  lists.
- An adapter update marks every connector that runs that adapter and no other.
  An update made outside Akerflux shows at the hourly check.
- A sign-in marks only its connector, also in a window: over SSH the server
  signs in and marks it, a window of a server on the same machine asks the
  server to read it. A connector that needed a sign-in and starts again, for
  example after a sign-in in a terminal, is marked too.
- `af models refresh CONNECTOR/PROVIDER` reads the whole connector, since one
  session lists all its providers, and reports that provider. Agents refresh
  only when the model they want is not listed.
- A server from before the catalog does not know `models.*` or
  `subagents.setups`: `af models` says it has to be restarted, and `af new ROLE`
  starts the role's one connector, model and effort as it did then. A window
  shows its roles with that one model and asks for the update before it saves
  a role or the models of a group.
- A refresh that succeeds replaces the whole list: models and providers that
  are gone leave the catalog. A connector that is removed or disabled leaves it
  too, also from `models.json`.
- A refresh that fails is no proof that anything is gone. The last list stays
  with its age and the failure; the next try comes 10 minutes later.

## Models of a role

`af new ROLE` asks `subagents.setups` for the role's models in priority order.
Each entry is skipped when its connector is not enabled, needs a sign-in, does
not offer the model or effort, or reports a [reached limit](usage-limits.md) for
it. The first remaining one starts; when the start or its first answer fails on a
limit, the next one does. The parent is told which entry it took and why it
skipped the others. Where no role or group has models, the agent must ask the
user and never choose models itself.
