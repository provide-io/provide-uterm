# Tunnels and HTTP inspection

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

The tunnel multiplexes terminal traffic, control messages and inspection data. Start with [inspection setup](../inspect.md) for CLI examples.

[Wire format](#wire-format) · [Limits](#input-limits-and-failure-behavior) · [Endpoints](#tunnel-endpoints) · [Authentication](#tunnel-auth) · [Inspection](#http-inspection-channel-0x03)

## Wire format

`[1 byte channel][1 byte flags][N bytes payload]` per binary WebSocket message.

Tunnel clients accept up to 1 MiB (1,048,576 bytes) per message by default.
The two header bytes count toward this limit. Fragmenting a message does
not reset the count. An oversized message ends the connection.

The watch viewer and control clients also default to 1 MiB. Set
`uterm watch --max-message-bytes N` to accept a different maximum.
The allowed range is 1 through 16,777,216 bytes, inclusive. For control
connections, Python and Rust use `max_message_bytes`, TypeScript uses
`maxMessageBytes`, Go uses `MaxMessageBytes` and C# uses the
`maxMessageBytes` constructor argument on `TermBridge`. These options
apply to WebSocket messages. Logical frames have separate size checks.

| Channel | Name | Payload | CLI command |
|---------|------|---------|-------------|
| `0x00` | Control | JSON: `open`, `resize`, `close`, `error` | all |
| `0x01` | Terminal | Raw PTY bytes or log lines | `uterm share`, `uterm inspect` |
| `0x02` | TCP | Raw TCP bytes | `uterm tunnel` |
| `0x03` | HTTP | Structured JSON: `http_req`, `http_res` | `uterm inspect` |

Flags: `0x00` = data, `0x01` = EOF (half-close).

## Input limits and failure behavior

The five native clients use the same examples for each decision. Byte counts
use UTF-8, including the bytes of multibyte characters. JSON nesting counts
the outer object as level one.

| Input | Accepted | On rejection | Shared cases |
|---|---|---|---|
| Gateway redirect | Same authority, absolute path up to 8,192 bytes, optional query. Preserve existing percent escapes. Omit destinations from diagnostics. | Never follow a target containing a second authority, a scheme, a fragment, a space or control characters. | [Redirects](../../spec/gateway_redirects.json) |
| Tunnel registration reply | JSON object up to 65,536 bytes and 64 levels deep. Known string fields can also be null. | Fail registration before opening the tunnel. Bound and sanitize error text. | [Registration](../../spec/tunnel_registration.json) |
| Inspection command | UTF-8 JSON object up to 64 levels deep, in text or a binary HTTP frame. Both toggles require a boolean `enabled`. A decision requires a nonempty string `id` and an explicit `forward`, `drop` or `modify`. Optional replacements on `modify` are a string map of headers and a canonical base64 body. | Ignore malformed commands without changing either switch or resolving a request. The existing timeout and its configured action still apply. | [Actions](../../spec/inspect_actions.json) |
| Watch and control | Integer byte limit in the range above. | Reject an invalid setting before connecting. End the connection on an oversized message. | [Message limits](../../packages/provide-uterm-ts/testdata/tunnelclient_golden.json) |

Before a full run, use `uv run python scripts/run_tunnel_security.py` in a
prepared checkout with the native dependencies installed and .NET packages
restored. The check runs Rust first. Use `--backend rust` to focus on one
port or `--validate-only` to check the fixtures without starting any clients.
Changes to a limit should include examples on both sides of the boundary and
a check of what happens to the connection after rejection.

## Tunnel endpoints

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Agent endpoint | `WSS /tunnel/{worker_id}` — registers a *tunnel* worker | `WSS /tunnel/{tunnel_id}` (via DO) — registers an *ordinary* worker socket in the Python Worker, a *tunnel* worker in the TypeScript one |
| Browser endpoint | `WSS /ws/browser/{id}/term` | same |
| Making a `pty` or `pty_capture` session, or changing its `connector_config` | for an admin of the server alone (no tenant, not limited to one session, no link); everybody else gets `403 only an admin of the server may run programs on it`. Python and TypeScript; the others follow with corpus `hostprograms` | has no sessions of these types |
| What a tunnel's agent shows | the session's output like any worker's: for its viewers, among the session's events as `term` with its secrets replaced and at most 8192 characters each, so for webhooks and fan-out too, and activity, as is a request of `uterm inspect` (corpus `workerframes`, `tunnel_data` and `activity`) | among the events as a worker's output is: without its secrets and at most 8192 characters each, as on FastAPI, also in recordings and for webhooks. Of a longer output both Workers look through 16384 characters, and leave out a word that is cut there if what is before it became short (corpus `cfkept`) |
| `POST /api/tunnels` | served | served |
| `DELETE /api/tunnels/{id}/tokens` | served (revocation) | served (revocation) |
| `POST /api/tunnels/{id}/tokens/rotate` | served (rotation) | served (rotation) |
| What is open when its right ends | closed: `4410 viewer access revoked` when a link gave it and nothing is left, else `4403 your access to this session has changed`; `4403 your access to this session cannot be checked` after 5 minutes without an answer of the policy engine; `4401 your sign-in has ended` when the JWT runs out that opened it, which means come back and sign in anew; a lease taken over HTTP is carried over by a newer sign-in of the same person that uses it. An event stream ends with `viewer_access_revoked`, `access_changed` or `sign_in_ended`, a request that waits with 401, 403 or 404 (corpus `withdrawn`; see [security considerations](../security-considerations.md#what-is-open-ends-with-the-right-to-it)). | closed likewise, but for the policy engine, which it does not have, and the event stream, which ends with its answer (row 25 of the [divergence matrix](../cloudflare-divergence-matrix.md)) |
| The agent's socket when its token ends | closed: `4410 the token of this tunnel is no longer valid`, at once when the tokens are revoked or rotated. That they expire ends no agent, and lets no other in. One opened with the token for every worker stays (corpus `withdrawn`, `agents`) | closed likewise |
| `POST /api/sessions/{id}/viewers/revoke` | served: refuses every `share:{id}:...` viewer token issued up to now and closes live share-viewer sockets with `4410 viewer access revoked` (also Go, C#, Rust, TS). An optional body `{"subject": "share:{id}:..."}` does the same for that one subject only: the session's other viewers keep watching and a token minted for the subject later is admitted. No body, a blank one, `null` or `{}` revokes the whole session, which also drops that session's subject cutoffs at or before it. Any other body, one past 4 KiB, or a subject that is not a string or spells a lone surrogate is `422 invalid request body`; a subject without the `share:{id}:` prefix, with nothing after it, or past 512 UTF-8 bytes is `422 subject must be a share subject of this session`. A new subject is refused with `429` when the session already holds 100 subject cutoffs or all sessions together hold 10 000. A subject revoke's answer adds `"subject"` (the subject applied); a whole-session answer has no `subject` key. Servers that support the body list `viewers.revoke.subject` in `/api/health` `features`; an older server ignores the body and revokes every viewer, so check before sending one. The browser elements treat 4410 as final and do not reconnect (`uterm:close` reports it) | not served (no share-viewer grants) |
| `GET /api/previous-sessions` | served (also Go, Rust, TS, C#): `{"sessions": [{"id", "display_name", "owner", "ended_at", "cols", "rows"}]}`, newest first (ties by id), only the ended PAM capture sessions the caller may read. History is read by fewer than the live session was: its owner, an admin, and an operator unless it was private, admin and operator being the caller's standing, asked of the authorization provider once a request rather than once a record (admin: the provider's `is_admin` with `session.control.hijack`, the take-over capability the live read's admin role requires, so a webhook provider decides it; an admin scoped to a session is admin of only that one; operator: the operator role, as the live read's role resolution reads it); nobody else, not even for a public session, and never a share viewer (a `share:` subject, a watch or a tunnel share), whatever its token: a grant is for the live stream, and its revocations are not kept across a restart. Each must also pass `can_read_session` on the definition it ended with. Empty when `session_persistence.previous_keep_days` is 0. Listed in `/api/health` `features` as `sessions.previous` when on, with `sessions.previous.owner` beside it (the same condition) for a client that needs to know the `PATCH` below is served | not served (no capture sessions) |
| `GET /api/previous-sessions/{id}` | served (also Go, Rust, TS): the listing's fields plus `"screen"` (the last `ansi_screen()`, rows joined with LF) and `"scrollback"` (plain-text rows that scrolled off above it, oldest first, at most `previous_scrollback_lines`), both through the output-redaction policy the live screen is redacted by, its rules fetched once a read; a policy that cannot answer: `503 output policy unavailable`, never the unredacted screen. Unknown, or its file gone since: `404 unknown previous session: {id}`; not readable by the caller (by the listing's rule): `403 insufficient privileges`, as the live session's read answers; a path-unsafe id: `422` | not served |
| `PATCH /api/previous-sessions/{id}` | served (also Go, Rust, TS, C#): reassigns an ended session, with a JSON object holding `owner` (a string, the live session's own rule for one) and/or `visibility` (`public`, `operator` or `private`) and nothing else; an empty body, another key, a `null` or a non-string owner, or a bad visibility: `422`. Only a caller that is both a global admin in the listing's sense (the provider's `is_admin` together with `session.control.hijack`, so neither an admin scoped to a session nor an admin token whose `scope` leaves out the take-over capability is one) and allowed the live `PATCH` by `can_mutate_session` with `session.control.update` may make the change, and a share viewer never may. Anyone else: `403 admin privileges required`. The body is judged only after the caller and the session, so the order is `401`, then `404`, then `403`, then `422`, whatever the body is, a missing, malformed or non-object one included (`422 invalid request body`). Unknown, off, or its file gone or unreadable since it was listed: `404 unknown previous session: {id}`. Answers `200` with the listing's fields for the record (no screen, no scrollback); the screen, the scrollback and `ended_at` are kept, and the change survives a restart. The new owner counts against the 20-per-owner cap, newest first, so a record that falls outside it is deleted by the change and answers `404`; a file that cannot be rewritten answers `500 previous session not saved` and leaves the old one. Audited as `previous_session.update` on success, with the body as its detail. Clients: Python `HijackClient.update_previous_session(session_id, *, owner=None, visibility=None)`, TypeScript `updatePreviousSession(sessionId, { owner?, visibility? })` | not served |
| Share URL (`?invite=...`) | `/s/{id}` → set HttpOnly cookie, 302 clean redirect | `/s/{id}` → set HttpOnly cookie, 302 clean redirect |
| Inspect view | `/app/inspect/{id}` | `/app/inspect/{id}` |

The Python Worker mounts the agent endpoint, but mounting it is not the same as
serving the multiplexed transport above, which the TypeScript Worker does. `entry/registry.py` matches
`/tunnel/{id}` and proxies it to the Durable Object, which upgrades it with the
ordinary worker socket role (`do/session_runtime/fetch.py`). Inbound frames are
decoded by `api/tunnel_routes.py`, which handles the control (`0x00`) and
HTTP-inspect (`0x03`) channels and folds every remaining channel into the
terminal channel — so TCP (`0x02`) is not demultiplexed — and because no
`is_tunnel_worker` state exists at the edge the browser-to-agent direction is
never re-encoded into channel framing. The tunnel-transport fragmentation
scenario is `unserved` on Cloudflare for that reason, recorded in
[`security-language-parity.md`](../security-language-parity.md#session-lifecycle-security)
and pinned as row 11 of
[`cloudflare-divergence-matrix.md`](../cloudflare-divergence-matrix.md).

## Tunnel auth

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Agent auth | Global `worker_bearer_token` OR per-session `worker_token`; a `TermHub` that a program builds without a token admits no worker unless it passes `allow_workers_without_token=True` | same; the worker does not start without `WORKER_BEARER_TOKEN` |
| Share token | `uterm_tunnel_{id}` cookie only after invite bootstrap | `uterm_tunnel_{id}` cookie only after invite bootstrap |
| Control token | `uterm_tunnel_{id}` cookie only after invite bootstrap | `uterm_tunnel_{id}` cookie only after invite bootstrap |
| Token TTL | Default 1h, configurable via `TunnelConfig.token_ttl_s`; `ttl_s` of a request up to 24 times that. It is the agent's token's too, which is asked when it connects and never again | Default 1h, configurable via `TUNNEL_TOKEN_TTL_S` env var; `ttl_s` likewise |
| Token revocation | `DELETE /api/tunnels/{id}/tokens` | `DELETE /api/tunnels/{id}/tokens` |
| Token rotation | `POST /api/tunnels/{id}/tokens/rotate` | `POST /api/tunnels/{id}/tokens/rotate` |
| IP binding | Optional (`TunnelConfig.ip_binding`): the links and the agent's token are good only from the address that asked for them | Optional (`TUNNEL_IP_BINDING` env var), likewise |
| Timing-safe compare | `secrets.compare_digest()` | same |
| Enumeration prevention | 404 for both "not found" and "invalid token" | same |

## HTTP inspection (channel 0x03)

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Channel 0x03 broadcast | `hub.broadcast()` + `hub.append_event()` | `runtime.broadcast_worker_frame()` |
| HTTP req/res JSON | Parsed, tagged `_channel: "http"`, broadcast to browsers | same |
| Invalid JSON handling | Logged as warning, dropped | same |
| Body < 256KB | Included as `body_b64` (base64) | same (agent-side encoding) |
| Body > 256KB | `body_truncated: true`, no `body_b64` | same |
| Binary content | `body_binary: true`, no `body_b64` | same |
| Inspect view | `/app/inspect/{id}` — live request list + detail | same |
