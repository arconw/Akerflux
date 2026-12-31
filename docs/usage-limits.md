# Usage limits of connectors

The Agent tab of the right panel shows how much of its subscription the
connector of the chat has used. `af limits` (`subagents.limits`) shows a parent
agent the same for its subagents. Akerflux does not switch a running chat, stop
a child or hold a message back. Only `af new ROLE` reads the limits of the
role's models before a start and skips one whose limit is reached
([model catalog](model-catalog.md)).

```mermaid
flowchart LR
    P[Parent: af limits] --> Cache{Answer from the last minute?}
    T[Agent tab opens] --> Cache
    B[Refresh button] --> Kind
    Cache -- yes --> Out[Limits]
    Cache -- no --> Kind{Connector}
    Kind -- Antigravity --> Usage[Its command: usage --json]
    Kind -- others --> ACP[Short-lived adapter: ACP quota/status]
    ACP -- Claude Code, no answer yet --> Session[Open a session, send no message, ask again]
    Usage --> Out
    ACP --> Out
    Session --> Out
```

What the connectors report, checked with real accounts on 2026-12-27:

| Connector | Source | Reported |
| --- | --- | --- |
| Claude Code ACP 0.120.1 | `quota/status` | 5-hour and weekly limits, a separate limit of a model, extra usage |
| Codex ACP 2.18.0 | `quota/status` | Weekly limit and credits |
| Antigravity 1.6.4 | `agy usage --json` | 5-hour and weekly limits of each model group. Google accounts only, not API keys |
| OpenCode 2.6.5 | nothing in ACP | Nothing. `opencode api` has an experimental route for OpenCode's own plan only, not for the providers |

- `quota/status` is an unstable ACP method, so `src/limits.rs` decodes it
  leniently and skips what it does not know. Older adapters show as "does not
  report usage limits". That includes Claude ACP 0.113.0 and Codex ACP 2.12.1,
  which installations made earlier keep until the user accepts the update.
- The connector starts with its own command, Env and the folder of the chat,
  so the answer belongs to the account that the chat uses.
- Akerflux reads no tokens and calls no provider. Account names, plan
  descriptions and links are dropped.
- A reached limit (`exceeded`, 100% used or an exhausted pool) blocks only the
  models it names: a limit whose name shares a word with some models of the
  connector, such as "Weekly Opus limit", counts for those, any other for all.
- The paid allowance beside a plan, Codex `credits` and Claude Code
  `extra_usage`, blocks no model: an account that bought no credits reports them
  as exhausted while its plan has room. Akerflux shows such an empty balance as
  "no credits"; a used-up spend limit stays "exhausted".
- Nothing is asked in the background. The tab reads when it opens or when a chat
  of another connector is selected, and on its refresh button. Google
  [permits](https://antigravity.google/docs/faq) running the unmodified CLI from
  another harness, but a forum answer
  [advises against](https://discuss.ai.google.dev/t/203283) reading `/usage`
  from other apps, so keep this on request.
