# Akerflux: authority, approvals and failures

## Authority

An ACP-launched agent receives a scoped terminal grant in the environment. Use that inherited authority; never try to become the owner.

- Keep `AKERFLUX_GRANT` private. Do not print it, write it to files or pass it to unrelated processes.
- Never pass `--owner`, read `owner.token`, or start a competing host.
- Grant issuance, approval resolution and MCP policy require the owner. If one is requestable, approval records permission but does not let you execute it; the owner must run it separately.
- `permissions.approve`, `permissions.deny` and `permissions.resolve` are owner decisions and cannot be requested.
- ACP-launched MCP inherits the same authenticated chat identity as the CLI. MCP uses an inherited grant regardless of caller marker and fails closed if the grant is missing. Never try another route to get broader authority.
- Akerflux chat Permissions apply to CLI and MCP calls. An independent local agent uses its local profile's agent access.
- The desktop chat controls the adapter's own mode, reasoning, permissions and sandbox. This CLI authority covers only Akerflux application operations.
- MCP policy controls tool discovery only. A supported operation called directly through MCP still reaches the host evaluator and may return `permission_request_pending`; `mcp policy` shows the resolved exposed tools.
- The catalog reports which operations are requestable and owner-only.

## What a credential sees

- An operation-wide terminal grant or profile allow names commands; it does not bind an unbound credential to a chat, workspace or target. An unbound credential therefore receives a successful empty filtered result from thread and session lists, even when the command is allowed. The empty list means the authorized set has no visible rows; it is not a permission denial.
- The same authority filter applies to list results, targeted metadata resolution, import-listing events and event resync snapshots.
- Global import agent, revision and seq fields are synchronization metadata and do not grant row access. Visible summaries may include message counts and active_turn; transcript and other protected content remain behind their separate gates.
- A thread or session lookup outside the chat's authority returns `permission_request_pending` before checking whether the target exists.
- For an unbound terminal credential, an explicit threads.read, threads.resolve or sessions.resolve allow still requires exact target approval. The request is bound to the authenticated credential and has owning_thread: null; approval does not reveal other rows or replace the separate transcript gate. After the owner decides, retry the same exact target.

## Approvals

With Allow all, Akerflux selects **Allow once** for harness tool permissions when offered. Plans for approval and questions or choices that need a user decision still reach the user.

For any requestable capability, an operation requiring approval returns `permission_request_pending` with a `request_id` and no protected result. Wait for the owner to decide, then retry the same operation.

- A matching approval grant allows that exact capability, target and scope unless a chat rule blocks it. An approved owner-only operation still returns `permission_denied` with a message that the owner must execute it separately.
- `akerflux --json permissions requests` lists requests for this chat, and `akerflux --json permissions status REQUEST_ID` inspects a known request.
- An implicit retry after denial returns `permission_request_denied`; after revocation it returns `grant_revoked`. These outcomes are final unless an explicit `permissions request` reopens the denied or revoked binding with a new request ID:

```sh
akerflux --json permissions request --capability threads.read --target 3 --scope thread --reason "Read thread 3"
```

- An approved session lookup is bound durably in `approvals.json` to the exact connector, session ID, canonical workspace and metadata row observed at the owner's decision. Other callers' listing activity does not affect that binding. A missing or unresolvable selector returns `not_found` without invalidating a resolved grant; a verified retarget invalidates it and needs a fresh approval.

## Importing sessions

Submit the exact `listing_id` and index together. The ID is generation-bound; if the listing was replaced, closed, expired, or belongs to another caller, retry listing and polling, then use the new ID. The CLI reports that case as `conflict` (-32003, exit 5) with `Session listing changed or expired. List sessions again.` and does not change selection or chats. A well-formed index absent from the current view is `not_found` (-32002, exit 5); malformed ID or index arguments are `invalid_argument` (-32602, exit 2).

## Failures and exit codes

```json
{"error":{"code":"permission_denied","message":"permission denied"}}
```

Exit status `4` covers permission denials and approval requests. Exit `2` is an argument or usage error, `3` is a host startup or transport failure, and `5` is an operation failure. A missing standing grant is generic; explicit configured policy denials name the rule. Report the decision and wait for the owner. Do not retry with owner credentials.

Exit `3` is a host startup or transport failure, not an authorization result. It covers a failed initial connection or an interrupted event stream. The socket codes below describe the initial connection:

- `host_unavailable`: the selected socket is missing or refused. Check the selected profile and host, then ask the operator to check them.
- `host_access_denied`: the operating system denied access to the endpoint (for example `os error 13`). The host may still be running. Report the endpoint and the OS error to the operator, and stay in your current authorization context.
- `host_connection_failed`: any other initial connection failure. Report the endpoint and the OS error to the operator.

Exit `3` alone does not establish that the host is stopped. Locally generated connection and stream-read failures carry no `rpc_code`. `permission_denied` with exit `4` can come from a local guard that rejects `--owner` before any connection, a credential failure while reading the owner token, or a host authorization decision. A permission denial alone does not show whether the command reached the host. Never pass `--owner`, read `owner.token`, start a host or change socket permissions to work around a transport failure, and never retry with owner authority. Do not start a host yourself from an agent context.
