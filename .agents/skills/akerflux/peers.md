# Akerflux: other chats

A peer is a chat that is not your own subagent. Write to it only with `af send`, as to any chat in Akerflux.

## Writing to a peer

`af send ID TEXT` (`akerflux --json threads send THREAD_ID "Please review the failing test"`) also reaches an explicitly addressed chat outside your direct delegation path.

- An accepted result contains `status` (`started` or `queued`), `queue_entry`, `peer_message_id`, and only `thread.id`. It grants no transcript access. Read the outgoing receipt through your own authorized `threads read`; the recipient transcript stays behind its separate read gate.
- Do not infer a peer reply or forward one automatically. Peer messages never auto-forward a child reply; a direct `subagents send` to an own child remains explicit delegation.
- A busy recipient gets the message in its running turn when a tool call ends, where its connector steers; `--after-turn` keeps it until the turn ends. Messages arrive in FIFO order. Add `--replace` after the text to drop your own messages still queued there; `replaced` lists them.
- Stop drops undelivered peer entries and preserves the existing user-message handoff; deletion drops remaining entries. Receipts settle as delivered or dropped, and host notices are transcript records that never start turns.
- A per-pair burst is limited to five accepted sends in 60 seconds, and a chain of messages between agents to four hops, counted over every message a turn received. Loop or stopped-recipient rejections include a reason and create no receipt.
- With Allow all, any chat may write to any other, whatever the hierarchy. Only the user's own rules stand in the way: an Ask or Block rule, or a sender connector's `peer_send` mode (`akerflux --json --owner agents config CONNECTOR_ID --peer-send default|approval|deny`). If a send answers `permission_request_pending`, nothing was stored or queued: send the same message again after the user decided.
- After a message to a chat that is not your child, and after you create a subagent, a `reminder` line names the Akerflux tool groups you can use.

## A team of your subagents

With Allow all, send directly with `af send ID TEXT` without setting up a team. With manual approvals, `af subagents team ID ID...` requests permission for the named children to message each other.

## Following a peer

When asked to follow a peer's work, use `af threads subscribe ID`. The target must be a different chat of the same rank.

- `[Akerflux] Peer update` names the source and completed turn. Reading the result transcript uses its own `threads.read` permission.
- A busy chat receives a grouped update when it is idle. Stop pauses delivery, and processing an update does not produce another peer update.
- `af threads unsubscribe ID` stops updates. Deletion or loss of authority ends the subscription, and a host restart clears subscriptions.
