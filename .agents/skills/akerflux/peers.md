# Akerflux: other chats

A peer is a chat that is not your own subagent. Write to it only with `af send`, as to any chat in Akerflux.

## Writing to a peer

`af send ID TEXT` (`akerflux --json threads send THREAD_ID "Please review the failing test"`) also reaches an explicitly addressed chat outside your direct delegation path.

- The host checks workspace authority and the exact `threads.send` target, and may return `permission_request_pending`. A pending request stores no text and enqueues nothing: wait for the owner, then retry the same message explicitly. Approval allows that exact send only.
- An accepted result contains `status` (`started` or `queued`), `queue_entry`, `peer_message_id`, and only `thread.id`. It grants no transcript access. Read the outgoing receipt through your own authorized `threads read`; the recipient transcript stays behind its separate read gate.
- Do not infer a peer reply or forward one automatically. Peer messages never auto-forward a child reply; a direct `subagents send` to an own child remains explicit delegation.
- Busy recipients receive messages in FIFO order. Add `--replace` after the text to drop your own messages still queued there; `replaced` lists them.
- Stop drops undelivered peer entries and preserves the existing user-message handoff; deletion drops remaining entries. Receipts settle as delivered or dropped, and host notices are transcript records that never start turns.
- A per-pair burst is limited to five accepted sends in 60 seconds. Loop or stopped-recipient rejections include a reason and create no receipt.
- The owner may set a sender connector's `peer_send` mode with `akerflux --json --owner agents config CONNECTOR_ID --peer-send default|approval|deny`. An exact grant wins. `default` uses workspace authority and chat rules, `approval` requests each uncovered send, and `deny` returns a rule-naming error.
- After a message to a chat that is not your child, and after you create a subagent, a `reminder` line names the Akerflux tool groups you can use.

## A team of your subagents

When several of your children need to talk to each other, run `af subagents team ID ID...` right after you create them. The user approves the named team once; members then use `af send` with each other's IDs without further requests. Tell each child the IDs of the others. The team gives no access to transcripts, and a changed team needs a new approval.

## Following a peer

When asked to follow a peer's work, use `af threads subscribe ID`. The target must be a different chat of the same rank. Workspace authority and the capability policy apply, with exact approval outside the standing rules.

- `[Akerflux] Peer update` names the source and completed turn. Reading the result transcript uses its own `threads.read` permission.
- A busy chat receives a grouped update when it is idle. Stop pauses delivery, and processing an update does not produce another peer update.
- `af threads unsubscribe ID` stops updates. Deletion or loss of authority ends the subscription, and a host restart clears subscriptions.
