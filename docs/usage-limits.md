# Usage limits of connectors

`af limits` (`subagents.limits`) shows a parent agent how much of each
subscription its subagents have used. Akerflux only reports: it does not switch
connectors, stop a child or hold a message back.

```mermaid
flowchart LR
    P[Parent: af limits] --> Host[Connectors of its own children]
    Host --> Cache{Answer from the last minute?}
    Cache -- yes --> P
    Cache -- no --> Kind{Connector}
    Kind -- Antigravity --> Usage[Its command: usage --json]
    Kind -- others --> ACP[Short-lived adapter: ACP quota/status]
    ACP -- Claude Code, no answer yet --> Session[Open a session, send no message, ask again]
    Usage --> P
    ACP --> P
    Session --> P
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
  report usage limits". That includes the pinned Claude ACP 0.113.0 and Codex
  ACP 2.12.1, until the user accepts the offered adapter update.
- The connector starts with its own command, Env and the folder of a child, so
  the answer belongs to the account that the child uses.
- Akerflux reads no tokens and calls no provider. Account names, plan
  descriptions and links are dropped.
- Nothing is asked in the background. Google
  [permits](https://antigravity.google/docs/faq) running the unmodified CLI from
  another harness, but a forum answer
  [advises against](https://discuss.ai.google.dev/t/203283) reading `/usage`
  from other apps, so keep this on request.
