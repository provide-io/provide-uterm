# Hijack Protocol Matrix

This matrix defines the backend capability contract consumed by `hijack.js`.

**Label vocabulary** — `served`, `unserved`, `unsupported`, `partial`, `N/A`
and the `Y`/`N` qualifiers are defined once in
[`docs/parity-labels.md`](./parity-labels.md). Use those words as written.

**Security controls that differ by language** (authz webhooks, CF Access, SPA SRI,
human VNC relay) are documented in
[`docs/security-language-parity.md`](./security-language-parity.md) — that doc is
the scope/de-scope source of truth for multi-language security parity.

## Hosted server and SDK comparison

This table describes implemented features. For test results, use a run of
[the live matrix](../conformance/live) at the commit being evaluated. Its
250 client/server cells cover ten scenarios for each of 25 language pairs.
The other 50 cells exercise [ten hosting scenarios](../conformance/live/hosting.json)
on each server, including encoding, late join and revoked host keys.

| Feature | Rust | Python | Go | C# | TypeScript |
|---|---|---|---|---|---|
| Hosted server | served | served (FastAPI) | served | served | served (Node) |
| Client library | crate | Python package | Go module | .NET library | npm package |
| Shell, ushell, Telnet, SSH, WebSocket, PTY and PTY capture | Y | Y | Y | Y | Y |
| Browser and worker sockets, resume, control leases | Y | Y | Y | Y | Y |
| Presence, idle turns and queued input | Y | Y | Y | Y | Y |
| Tunnels, share, watch and inspection | Y | Y | Y | Y | Y |
| Recording, replay and snapshots | Y | Y | Y | Y | Y |
| SSH gateway login and SSH terminal encoding | Y | Y | Y | Y | Y |
| Roles, keys, identity and authorization webhooks | Y | Y | Y | Y | Y |
| Fan-out, approvals, GUI and VNC relay | Y | Y | Y | Y | Y |
| Manager and fleet orchestration | Y | Y | Y | Y | Y |
| provide-telemetry request context | Y | Y | Y | Y | Y |
| [MCP tools](#mcp-tools) | Y | Y | Y | partial (6 lease tools) | Y (SDK transport) |
| FastAPI embedding | N/A | Y | N/A | N/A | N/A |
| Separate Worker implementation | N | Y | N | N | Y |

The Workers have [their own scope](./cloudflare-divergence-matrix.md).
The live cells cover hosted servers only. Check platform requirements before
choosing a server. For example, [Rust](../packages/provide-uterm-rust/README.md)
limits JWT algorithms, [Go](../packages/provide-uterm-go/README.md) supports
fewer image formats, [C#](../packages/provide-uterm-csharp/README.md) refuses
some recording, governance and idle timeout settings, and
[Node](../packages/provide-uterm-ts/README.md#settings) cannot verify Unix
socket peer UIDs.

## TypeScript runtime status

`uterm-ts server` of `packages/provide-uterm-ts` serves this matrix from Node,
over HTTP and WebSockets, but for what is named below the table:

| Surface | TypeScript routes |
|---|---|
| Worker and browser terminals | `WS /ws/worker/{id}/term`, `WS /ws/browser/{id}/term`: roles, hijack, resume, open mode, limits and close codes |
| Session lifecycle | list, create, read, update and delete under `/api/sessions`; `connect`, `disconnect`, `restart`, `mode`, `clear`, `analyze`, `annotate`; `auto_start` |
| Session output | `snapshot` (with `wait_ms`), `events`, `events/watch`, `events/stream`, `recording`, `recording/entries`, `recording/download` |
| Hijack lease | `acquire`, `heartbeat`, `snapshot`, `events`, `send`, `step`, `release` under `/worker/{id}/hijack` |
| Worker control | `/worker/{id}/input_mode`, `/worker/{id}/disconnect_worker` |
| Viewers and approvals | `viewers/revoke`, `/api/approvals` with `approve` and `reject` |
| API keys | create, list and revoke under `/api/keys` |
| Fan-out | the five routes under `/api/fanout/groups`, `fanout_send` on the browser socket |
| DeckMux presence | `presence_sync`, `presence_update`, `presence_leave`, `queued_input`, `control_request`, `control_transfer` on the browser socket |
| Session webhooks | `POST`, `GET` and `DELETE` under `/api/sessions/{id}/webhooks`; signed deliveries under [the egress rules](../conformance/EGRESS_GUARD.md) |
| Connection profiles | the six routes under `/api/profiles`, kept in `profiles.directory` |
| Graphical targets | the five routes under `/api/graphical-targets`, with those of `[[graphical_targets]]` |
| Consoles | `POST /worker/{id}/gui/attach`; `gui/screenshot`, `click`, `type`, `key`, `drag` and the `gui/vnc` relay under a hijack lease; RFB and litevirt |
| Web interface | the six pages below `ui.app_path`; with `--frontend-dir`, the frontend's files below `ui.assets_path` |
| Captured logins | the notify socket and the login records of `[pam]`, `POST /api/pam-events`, the relay; sessions kept across a restart, and the three routes under `/api/previous-sessions` |
| Probes | `/api/health`, `/healthz`, `/readyz` |
| Tunnels and share links | `POST /api/connect`, `POST /api/tunnels`, `DELETE` and `POST …/rotate` of `/api/tunnels/{id}/tokens`, and `/s/{id}`, which exchanges a link for a cookie; `WS /tunnel/{id}`, with the exchanges of a web server that is inspected or intercepted |
| Operations | `/api/metrics`, `/api/metrics/prometheus`, `/api/security-posture`; the counters need credentials too |

Sessions run on the `shell`, `telnet`, `ssh`, `websocket`, `pty` and `ushell`
connectors, and `pty_capture` for captured logins. A session runs as the server's
own account and as no other, and no producer's keystroke socket (channel `0x06`
below) is believed, since the runtime does not say who is at the other end of a
Unix socket. It authenticates in every mode of the reference, webhook included. It refuses to start with a setting whose protection
it does not implement; the
[package README](../packages/provide-uterm-ts/README.md#settings) lists them.

It is a server of the live matrix (`conformance/live`), and
`UTERM_TEST_BACKEND=typescript` runs the browser suites against it. CI does both,
in the jobs `live-matrix` and `multi-backend-playwright`.

`uterm-ts` has every command of `uterm`: `server`, `proxy`, `listen`, `share`,
`tunnel`, `inspect`, `watch`, `audit`, `gateway` and `ssh-key`.

Which connector types each server hosts is checked, not only said: the live matrix
uses a session of every type on every server, and
[`hosting.json`](../conformance/live/hosting.json) names the servers that do not
host one, each with the reason.

## Multi-session fan-out

Fan-out has a stricter security contract than ordinary group access: access to
a group never implies access to the sessions in it. Every send re-resolves each
member and checks the calling principal's current session authorization. A
revoked, deleted, or still-dormant member is reported as failed and receives no
input or observer notification.

All five backends use the configuration key `fanout_allow_unknown_members`,
which defaults to `false`. Setting it to `true` permits a global administrator
to create a group containing dormant IDs, but it does not weaken send-time
authorization.

All five REST operations — create, list, delete, send, and grant — require an
authenticated global administrator. Session-scoped admins are rejected before
request parsing or group lookup.

Label definitions: [`docs/parity-labels.md`](./parity-labels.md).

| Capability | Python FastAPI | Go | C# | Rust | TypeScript |
|---|:---:|:---:|:---:|:---:|:---:|
| Fan-out REST surface served | Y | Y | Y | Y | Y |
| Global admin required for create/list/delete/send/grant | Y | Y | Y | Y | Y |
| Browser-WS fan-out send served | Y | Y | Y | Y | Y |
| Reject unknown members by default | Y | Y | Y | Y | Y |
| Explicit dormant-member opt-in | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` |
| Reauthorize every member on send | Y (REST + browser WS) | Y (REST + browser WS) | Y (REST + browser WS) | Y (REST + browser WS) | Y (REST + browser WS) |
| Reauthorize approval release | Y | Y | Y | Y | Y |
| Group grant cannot bypass session authz | Y | Y | Y | Y | Y |
| Configured governance behavior | served — webhook deny/hold/release; errors fail closed | served — webhook deny/hold/release; errors fail closed | served — webhook deny/hold/release; errors fail closed | served — webhook deny/hold/release; errors fail closed | served — webhook deny/hold/release; errors fail closed |
| Parallel/sequential collection and divergence | Y | Y | Y | Y | Y |
| Live `fanout.rest.strict` server cell | Y | Y | Y | Y | Y |

The Go, C#, Rust, and TypeScript servers ask the webhook of `governance.policy_webhook_url`
before a fan-out send, on both the REST route and the browser socket, and once
more when an approval releases the command
(`packages/provide-uterm-go/server/routes_fanout_test.go`,
`packages/provide-uterm-csharp/tests/Provide.Uterm.Tests/FanoutPolicyTests.cs`,
`packages/provide-uterm-rust/tests/server_policy_webhook.rs`,
`packages/provide-uterm-ts/src/server/fanout.test.ts`).

`conformance/live/scenarios/010_fanout_strict_admission.json` executes the
strict-default REST contract across all five backends with clients from all
five languages.
The harness requires the selected client's registered static capabilities and
the running server's announcement to contain `fanout.rest.strict` before it
launches the client. It validates the returned client capabilities again after
the run.
The richer cases that require mid-scenario authorization mutation, policy
infrastructure, capture lifecycle checks, store concurrency, or deadline
control are defined by `spec/fanout_security_scenarios.json` and executed by
`scripts/run_fanout_security_scenarios.py`.

## Hosted SSH terminal encoding

Set `connector_config.encoding` to `"utf-8"` (the default) or `"cp437"`.
The same setting controls keystrokes and output. UTF-8 characters can span
multiple reads. Invalid sequences and an incomplete final character appear
as U+FFFD. CP437 hosts receive `?` for each unrepresentable character.
All other values, including explicit null, are rejected.

## Logging in through an SSH gateway

The design, and what every port is held to, is in
[`docs/ard-ssh-gateway-login.md`](./ard-ssh-gateway-login.md). A server without
`[[auth.gateways]]` has none of these routes, and neither has the Cloudflare
Worker ([row 24](./cloudflare-divergence-matrix.md)).

| Route | Credential | Answer |
|---|---|---|
| `POST /api/gateway/key` | pass, `act` `key` | `{"known": bool}` |
| `GET /api/gateway/sessions` | pass, `act` `sessions` | `subject`, `role`, `sessions` |
| `WS /ws/browser/{id}/term` | pass, `act` `open`, `sid` | the terminal; closed with 4403 when the key ends |
| `GET`, `POST /api/ssh-keys`, `DELETE /api/ssh-keys/{fingerprint}` | an ordinary login | the registered keys |
| `GET /app/ssh-keys` | any login | the page for one's own keys, or where it is with another `ui.app_path` |

A pass is `Authorization: UtermGateway TOKEN`; the corpora are `gatewaypass`,
`sshkeys` and `gatewaylogin`.

## Where a port's server differs from the reference

| Surface | Python | Elsewhere |
|---|---|---|
| `/docs`, `/redoc` and `/openapi.json` | served; they come with the web framework | not there |
| A host name to listen on that has several addresses, as `localhost` has | listens on all of them | Rust and TypeScript: on its IPv4 address |
| Half of a character in what a client sends (`"\ud800"` in JSON) | becomes `?` | Go: becomes U+FFFD |
| `render` in a `ushell` session | PNG, APNG, GIF, JPEG, WebP, BMP, TIFF and more | Go: PNG, APNG, GIF and JPEG. C# also reads WebP. Rust: all but a TIFF in YCbCr or Lab colours. TypeScript: also WebP, BMP and TIFF, with the exceptions its README names. What is not read is refused by name |

## Hijack control

This table recorded a Cloudflare divergence that had stopped being true: it
advertised `hijack_control=rest` and a `use_rest_hijack_api` refusal for the
three WS hijack frames. The Worker emits `"ws"` from all three of its hello
paths and serves all three frames, and that refusal code exists nowhere in the
tree — the doc was its only occurrence. Pinned now by
`packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py`, so the
next drift fails a test rather than sitting here. `mcp_supported` and
`vnc_supported` are *omitted* from the Worker's hello rather than sent as
`false`; the frame schema defaults them to `false` for a consumer that reads
them positionally.

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| `hello.hijack_control` | `ws` | `ws` |
| `hello.hijack_step_supported` | `true` | `true` |
| `hello.mcp_supported` | `true` | key omitted |
| `hello.vnc_supported` | `true` | key omitted |
| Human VNC relay (browser RFB proxy) | `WS …/hijack/{id}/gui/vnc` (authz + RFB filter; litevirt or RFB console) | N/A |
| WS frame `hijack_request` | served | served |
| WS frame `hijack_release` | served | served |
| WS frame `hijack_step` | served | served |
| REST `/hijack/acquire` | served | served |
| REST `/hijack/{id}/heartbeat` | served | served |
| REST `/hijack/{id}/release` | served | served |
| REST `/hijack/{id}/step` | served | served |
| REST `/hijack/{id}/send` | served | served |
| REST `/hijack/{id}/snapshot` | served | served |
| REST `/hijack/{id}/events` | served | served |

## Session resumption

Opt-in feature. Enabled on FastAPI by passing `resume_store` to `TermHub`; always enabled on the CF backend (SQLite-backed).

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| `hello.resume_supported` | `true` when store configured, else absent | `true` always |
| `hello.resume_token` | opaque token (256-bit, urlsafe) | the same, and a digest of whom it was given to (corpus `cfresumetoken`) |
| `hello.resumed` | `true` on successful resume | `true` on successful resume |
| WS frame `{"type":"resume","token":"…"}` | served (first message after connect) | served (any browser message) |
| Token TTL | configurable via `resume_ttl_s` (default 300s) | configurable via `resume_ttl_s` (default 300s) |
| Token storage | `InMemoryResumeStore` (default) or pluggable | DO SQLite `resume_tokens` table |
| Who a token is good for | the person (issuer, tenant, subject) it was given to, or the link of somebody who did not sign in; shown by anybody else it is used up | likewise |
| Token lifetime after disconnect | preserved until TTL | preserved until TTL |
| Invalid/expired token behavior | silently ignored, fresh session stands | silently ignored, fresh session stands |
| Hijack ownership recovery | yes, if lease still active and no new owner | yes, if lease still active and no new owner |
| Browser storage | `sessionStorage` keyed by `uterm_resume_{worker_id}` | same |

## Client behavior contract

- The client must key behavior on `hello.hijack_control` (or `hello.capabilities.hijack_control`).
- The client must not assume backend type by URL or deployment.
- Unsupported WS control paths must degrade to REST when `hijack_control=rest`.
- If `hello.resume_supported` is `true` and a stored token exists, the client must send `{"type":"resume","token":"…"}` as its first message after connect.
- The client must update its stored token on every hello (initial and resumed) — tokens are rotated on each resume.
- Resume tokens are opaque session handles. They restore the lower of the
  token's role and the browser's own, and only for whoever they were given to;
  consumers on FastAPI with further conditions provide `on_resume` when constructing `TermHub`.

### MCP tools

Python, Rust, Go and TypeScript share the [MCP wire corpus](../packages/provide-uterm-ts/testdata/mcpwire_golden.json).
It records 28 schemas in argument order, 141 calls and 49 argument cases.
The Rust crate exposes the server through its `mcp` module and ships the
`uterm-mcp` program for standard input and output. TypeScript callers attach
an SDK transport. The C# server exposes six lease tools over its authenticated
`/mcp` WebSocket for operators and admins. C# has no standalone `uterm-mcp`
program.

The Go SDK includes an empty `annotations` object in tool descriptions.
Its replay omits that empty field when comparing schemas. An unknown tool
produces a protocol error in Go before a handler runs. The Python corpus
represents that refusal as a tool result.

### Transport close (client side)

No wire bytes change here: this is how every client port *reports* the end of a
connection. The contract is `provide.uterm.transport_close` (Python), mirrored
by `TransportClose` in TypeScript, Go, C# and Rust, and pinned for all five by
`close_cases` in `spec/behavior_vectors.json` (generated from the Python
reference by `scripts/generate_behavior_vectors.py`).

| Event | Initiator | Code / reason |
|---|---|---|
| WebSocket close frame received first (or only) | `remote` | from the received frame |
| WebSocket close frame sent first (or only), e.g. keepalive timeout | `local` | from the sent frame (`1011 keepalive ping timeout`) |
| WebSocket ended with no close frame | `unknown` | none |
| Telnet EOF, or peer reset on receive/send | `remote` | none |
| Telnet broken pipe | `unknown` | none |
| Telnet receive-buffer cap exceeded | `local` | reason `receive buffer exceeded` |
| Chaos injected disconnect | `unknown` | reason `injected disconnect` |

`summary()` is `"<initiator> close"`, then the code and reason when present,
then `" (<detail>)"` when there is a detail; a code of `0` is a code, not an
absent one. Port gaps are skipped by name in each port's vector test: C# has no
chaos transport.

Each port's reconnecting wrapper keeps the close that triggered its last
reconnect, or the final attempt when the retries ran out: Python
`ReconnectingSession.last_close`, TypeScript `lastClose`, Go
`ReconnectingTransport.LastClose()`, C# `ReconnectingTransport.LastClose` and
Rust `ReconnectingTransport::last_close()`.
It is set from a retried failure that carried a typed close; the session-level
wrappers (Python, TypeScript) also take the dropped session's own close info
before closing it. An untyped drop leaves the previous value in place.
`spec/uterm-api.yaml` requires `last_close` in Python, Go and C#.

## Tunnel protocol

Binary multiplexed WebSocket framing for terminal sharing, TCP forwarding, and HTTP inspection.

### Wire format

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

### Input limits and failure behavior

The five native clients use the same examples for each decision. Byte counts
use UTF-8, including the bytes of multibyte characters. JSON nesting counts
the outer object as level one.

| Input | Accepted | On rejection | Shared cases |
|---|---|---|---|
| Gateway redirect | Same authority, absolute path up to 8,192 bytes, optional query. Preserve existing percent escapes. Omit destinations from diagnostics. | Never follow a target containing a second authority, a scheme, a fragment, a space or control characters. | [Redirects](../spec/gateway_redirects.json) |
| Tunnel registration reply | JSON object up to 65,536 bytes and 64 levels deep. Known string fields can also be null. | Fail registration before opening the tunnel. Bound and sanitize error text. | [Registration](../spec/tunnel_registration.json) |
| Inspection command | UTF-8 JSON object up to 64 levels deep, in text or a binary HTTP frame. Both toggles require a boolean `enabled`. A decision requires a nonempty string `id` and an explicit `forward`, `drop` or `modify`. Optional replacements on `modify` are a string map of headers and a canonical base64 body. | Ignore malformed commands without changing either switch or resolving a request. The existing timeout and its configured action still apply. | [Actions](../spec/inspect_actions.json) |
| Watch and control | Integer byte limit in the range above. | Reject an invalid setting before connecting. End the connection on an oversized message. | [Message limits](../packages/provide-uterm-ts/testdata/tunnelclient_golden.json) |

Before a full run, use `uv run python scripts/run_tunnel_security.py` in a
prepared checkout with the native dependencies installed and .NET packages
restored. The check runs Rust first. Use `--backend rust` to focus on one
port or `--validate-only` to check the fixtures without starting any clients.
Changes to a limit should include examples on both sides of the boundary and
a check of what happens to the connection after rejection.

### Request telemetry

All five hosted servers use the published provide-telemetry 0.12.0 SDK.
The [shared trace cases](../spec/telemetry_trace.json) cover one version-00
`traceparent`, nonzero lowercase hexadecimal trace and span IDs, and two
lowercase hexadecimal flag digits. Missing, repeated or invalid headers leave
the request uncorrelated. Each request has its own context. Vendor state and
baggage from the caller stay out of it. Access logs use the route template
or a fixed fallback. They omit raw paths, query strings and caller request IDs.

The security check runs the trace cases in every language and exercises
consent and sampling. Rust and Python also check sampling flags on existing
outbound calls. These checks do not require a telemetry collector. The Node
CLI reserves standard output for command results. Libraries leave telemetry
configuration to the application that embeds them.

### Tunnel endpoints

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Agent endpoint | `WSS /tunnel/{worker_id}` — registers a *tunnel* worker | `WSS /tunnel/{tunnel_id}` (via DO) — registers an *ordinary* worker socket in the Python Worker, a *tunnel* worker in the TypeScript one |
| Browser endpoint | `WSS /ws/browser/{id}/term` | same |
| Making a `pty` or `pty_capture` session, or changing its `connector_config` | for an admin of the server alone (no tenant, not limited to one session, no link); everybody else gets `403 only an admin of the server may run programs on it`. Python and TypeScript; the others follow with corpus `hostprograms` | has no sessions of these types |
| What a tunnel's agent shows | the session's output like any worker's: for its viewers, among the session's events as `term` with its secrets replaced and at most 8192 characters each, so for webhooks and fan-out too, and activity, as is a request of `uterm inspect` (corpus `workerframes`, `tunnel_data` and `activity`) | among the events as a worker's output is: without its secrets and at most 8192 characters each, as on FastAPI, also in recordings and for webhooks. Of a longer output both Workers look through 16384 characters, and leave out a word that is cut there if what is before it became short (corpus `cfkept`) |
| `POST /api/tunnels` | served | served |
| `DELETE /api/tunnels/{id}/tokens` | served (revocation) | served (revocation) |
| `POST /api/tunnels/{id}/tokens/rotate` | served (rotation) | served (rotation) |
| What is open when its right ends | closed: `4410 viewer access revoked` when a link gave it and nothing is left, else `4403 your access to this session has changed`; `4403 your access to this session cannot be checked` after 5 minutes without an answer of the policy engine; `4401 your sign-in has ended` when the JWT runs out that opened it, which means come back and sign in anew; a lease taken over HTTP is carried over by a newer sign-in of the same person that uses it. An event stream ends with `viewer_access_revoked`, `access_changed` or `sign_in_ended`, a request that waits with 401, 403 or 404 (corpus `withdrawn`; see [security considerations](./security-considerations.md#what-is-open-ends-with-the-right-to-it)). | closed likewise, but for the policy engine, which it does not have, and the event stream, which ends with its answer (row 25 of the [divergence matrix](./cloudflare-divergence-matrix.md)) |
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
[`security-language-parity.md`](./security-language-parity.md#session-lifecycle-security)
and pinned as row 11 of
[`cloudflare-divergence-matrix.md`](./cloudflare-divergence-matrix.md).

### Tunnel auth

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

### HTTP inspection (channel 0x03)

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Channel 0x03 broadcast | `hub.broadcast()` + `hub.append_event()` | `runtime.broadcast_worker_frame()` |
| HTTP req/res JSON | Parsed, tagged `_channel: "http"`, broadcast to browsers | same |
| Invalid JSON handling | Logged as warning, dropped | same |
| Body < 256KB | Included as `body_b64` (base64) | same (agent-side encoding) |
| Body > 256KB | `body_truncated: true`, no `body_b64` | same |
| Binary content | `body_binary: true`, no `body_b64` | same |
| Inspect view | `/app/inspect/{id}` — live request list + detail | same |

## Capture wire

What a `pty_capture` session reads from its Unix socket: traffic captured from
a program by `libuterm_capture` (the LD_PRELOAD/DYLD shim), plus what the pty's
owner adds. Owner-only socket (`0600`) unless
`[pam] capture_socket_mode` says otherwise (below).

### Capture socket mode

`[pam] capture_socket_mode` is the permission every capture socket the server
binds for a `pty_capture` session gets: the ones PAM asks for in
`capture_socket_dir`, the ones a sessions API create names in its
`connector_config.socket_path` (a play mirror beside them, say), and the ones
re-bound for a session kept across a restart. Connecting to a Unix socket needs
write permission on it, so the mode says who may produce into the socket, and
so read and type into the terminal.

- A TOML integer, `0o600` (the default: only the server's user) or `0o660`
  (the socket directory's group too). It is for a server that runs as a user
  of its own while the producers (the shim, a session supervisor) run as
  another. The group comes from the directory, made setgid, so the server
  needs no chown and no group name.
- Anything else is refused at load, naming the key: another mode
  `pam.capture_socket_mode must be 0o600 or 0o660, got: 0o644` (written as
  Python's `oct()` writes it, `-0o1` for a negative one), and a value that is
  not an integer (a string such as `"0o660"` or `"432"`, a float, a bool)
  `pam.capture_socket_mode must be an integer: 0o600 or 0o660`. Python prefixes
  its config errors `Value error, `, as for every field. JavaScript has one
  number type, so TypeScript reads `432.0` as 432 and accepts it.
- The mode is set between the bind and the listen: until it listens, a socket
  refuses every connection. No umask is changed, which is the whole process's.
- The mode is the server's, never the session's: the runtime adds it to the
  config a capture connector is given (`socket_mode`), over anything the
  stored `connector_config` says, and it is never stored, so a kept session's
  file does not carry it. A capture connector built directly accepts
  `socket_mode` (`0o600` or `0o660`, refused otherwise as
  `capture socket mode must be ...`); a different mode for a running one is
  left for a restart, as a different socket is.
- Not the PAM notify socket: `pam_uterm` writes that one as root, and it stays
  owner-only.
- `/api/health` lists `capture.socket_mode` in `features` when the mode is
  `0o660` (Python, Go, Rust and TypeScript), so a producer running as another user can tell
  that it will be able to connect.

`[1 byte channel][4 bytes length, big-endian][N bytes payload]`, `N` at most
16 MiB; a larger claim drops the connection before the body is read.

| Channel | Name | Payload | Sent by | Python server | Go server | Rust server |
|---------|------|---------|---------|---------------|-----------|---|
| `0x01` | stdout | Raw bytes the program wrote | shim | Screen (emulated), streamed as `term` | Screen (emulated by the hosted `TransportSession`), streamed as `term` | Screen (emulated by the hosted `TransportSession`), streamed as `term` |
| `0x02` | stdin | Raw bytes the program read | shim | Counted for analysis | Counted for analysis | Counted for analysis |
| `0x03` | connect | Peer address, UTF-8 | shim | Logged for analysis (last 100) | Logged for analysis (last 100) | Logged for analysis (last 100) |
| `0x04` | stats | Shim writer counters, ASCII `key=value` | shim | Reported in analysis | Ignored | Reported in analysis |
| `0x05` | geometry | `>HH` cols, rows; each 1-1000 | pty owner (supervisor); the LD_PRELOAD shim too, from `TIOCGWINSZ` on connect and at most once per 250 ms on the write path, when the size changed | `CaptureConnector` resizes as `reconfigure` does (re-emulates output since the last clear), and `poll_messages` returns a `snapshot`, which the runtime sends to the hub | `pty.CaptureConnector` takes the size and returns a `snapshot`; `CaptureTransport` turns it into `TransportSession.Resize` (the session's emulator rebuilt at the new size from output since the last clear), and the worker bridge sends the hub a `snapshot` unasked | As Go: `pty::CaptureConnector` takes the size and returns a `snapshot`; `connectors::CaptureTransport` resizes the session's emulator |
| `0x06` | input | UTF-8 absolute path; the producer's keystroke-socket path. Empty payload withdraws | A producer that can deliver keystrokes (a supervisor); never the shim, which has no keystroke socket to name | `CaptureConnector.poll_messages` validates the path convention (`.sock` → `.stdin.sock`), the peer (`SO_PEERCRED` pid must be the login's pid or a descendant, walking `/proc` parent links), then sets `stdin_socket_path` in place, closing any open writer. An admin-set path in the config wins over an announcement | `pty.CaptureConnector.PollMessages` mirrors the Python logic: convention check, peer-pid check, `stdinSocketPath` set in place. `configStdinSocketPath` field tracks the config-set path so an admin PATCH wins | As Python: `CaptureConnector::poll_messages` checks the path convention and the peer; a config-set path wins |

- A reader ignores a channel it does not know, so a producer can send a newer
  channel to an older connector unconditionally.
- A geometry payload that is not exactly four bytes, or names a side outside
  1-1000, is ignored and the stream continues (its length kept the framing
  intact). A geometry naming the current size emits nothing; of several
  read in one poll, the last valid one is applied, once, and painted once.
- Either way the hub broadcasts the worker's `snapshot` to every viewer and
  watcher; that is how they learn the size. A restarted Go session comes back
  at the last geometry, not the configured size.
- An admin `PATCH` that carries the size the config already named (a stored
  definition replaced for another reason) leaves a geometry-set size alone in
  Python and Go; one naming a new size applies. The stored definition keeps the
  configured size either way.
- Geometry is state, but it shares the capture queue (4096 frames, oldest
  dropped first): under backpressure a geometry frame can be lost, so a
  producer resends it on its next resize, or periodically.
- After a geometry frame the connector's snapshots report the new `cols` and
  `rows`. `uterm-session` dispatches `uterm:geometry` (`detail: {cols, rows}`)
  when a snapshot's size (positive whole numbers only) differs from the last it
  saw since its terminal was made, after that terminal exists and before it
  paints the snapshot, so a page that sizes its own terminal can follow.
- Declared in `provide.uterm.pty.capture` (Python), `pty/capture.go` (Go),
  `src/pty/captureframe.rs` (Rust),
  `src/pty/capture.ts` (TypeScript), `Pty/CaptureConnector.cs` (C#) and
  `native/capture/capture.c` (the shim). `scripts/check_protocol_drift.py`
  requires all six to declare the same channels with the same bytes.
- `capture_geometry_frame` in `spec/behavior_vectors.json` (generated from the
  Python reference) holds all five connectors
  to one reading of each frame.
- `capture_input_frame` in `spec/behavior_vectors.json` holds `parse_input_path`
  (the parser) to the same shapes across ports: accepted absolute path, root-only,
  empty (withdraw), relative (rejected), non-UTF-8 (rejected), over-max-len
  (rejected). The connector's convention check and peer-pid check are tested
  separately; the vectors test the parser only.
- The input channel's path convention keeps the path out of a producer's
  choosing: the connector accepts only the capture socket's path with `.sock`
  replaced by `.stdin.sock` (Black Betty's `remote_input_socket_from_capture_socket`).
  A future relaxed rule (any socket in the capture directory) needs no wire change.
- The peer check (`SO_PEERCRED` pid must be the login's pid or a descendant,
  walking `/proc/<pid>/stat` parent links, at most 64 steps) is Linux-only.
  On macOS (no `SO_PEERCRED`), `0x06` is refused with
  `capture_input_refused reason=peer_unverifiable`; an admin-set
  `stdin_socket_path` still works there.
- An empty `0x06` payload withdraws the path: the connector clears
  `stdin_socket_path` and closes any open writer, as `reconfigure` does when
  `stdin_socket_path` is cleared. A producer announces the path on every
  connect, so the first `0x06` wins and subsequent ones are idempotent.
- The TypeScript connector treats the frames as Rust's does, but refuses `0x06`
  on every system with `peer_unverifiable`: Node has no `SO_PEERCRED`.

### Capture sessions across a restart

`[session_persistence]`. A PAM capture session, one
whose id is `pam-<user>-capture-<pid>-<start ticks>` (`<user>` ASCII
`[A-Za-z0-9_-]`, the id at most 200 bytes, pid and ticks int64), is kept in one
JSON file under `state_dir`: `live/<id>.json` while it exists,
`previous/<id>.json` once it has ended.

`state_dir` is named outright, never derived, so two servers do not share one
by accident: required when `persist_capture` is on or `previous_keep_days` is
above 0 (`session_persistence.state_dir is required when
session_persistence.persist_capture is on or session_persistence.previous_keep_days
is above 0`), and absolute (`session_persistence.state_dir must be an absolute
path, got: <path>`, the path as `pathlib` writes it). At startup it is created
`0700` if missing (its parent must exist), and a server whose `state_dir` is
not a `0700` directory this user owns does not start:
`session_persistence.state_dir <path>: mode 0755, not 0700`, `...: not a
directory this user owns`, or `...: cannot create: ENOENT`. A `live/` or
`previous/` directory that will not do the same way is skipped with
`capture_state_dir_ignored` (`error=` the reason, or `cannot list: EACCES`),
never fatal. Both ports write and read the same
format (`packages/provide-uterm-go/capturestate/testdata/capture_record_golden.json`
holds the reference's files and its refusals):

```json
{"format": 1, "kind": "live",
 "session": {"session_id": "...", "connector_type": "pty_capture", "...": "the whole definition"},
 "recording_instance": "<hex>", "login": {"pid": 4242, "start_ticks": 777},
 "screen": {"ansi": "<ansi_screen()>", "cols": 80, "rows": 24},
 "scrollback": ["<plain text>"], "saved_at": 1760875200.5}
```

A previous record has `"kind": "previous"` and `"ended_at"`; `screen` is
`null` until one was taken. Both ports judge a file on its JSON, so they accept
and refuse the same files.

- `format` is the compatibility contract: a newer one than the build reads is
  refused (`newer format: 2`), one below 1 or not an integer is `unknown
  format`. A change an older build could not read safely, beyond a definition
  key added or removed, is a new format.
- Within a format, builds may differ in the definition's keys, since an
  upgrade or a downgrade restarts on the files the other build wrote. A key
  this build does not know is ignored, never folded into `connector_config`
  and never matched by case; it is noted once a file at load, as
  `capture_state_keys_ignored path=... keys=a,b` at info, not a warning. A
  missing key that has a default takes the model's (`display_name` the id,
  `input_mode` `open`, `auto_start` true, `tags` `[]`, `recording_enabled`
  null, `created_at` now, `ephemeral` and `presence` false,
  `auto_transfer_idle_s` 30, `keystroke_queue` `display`, `keystroke_replay_confirm` true). `session_id`,
  `connector_type`, `connector_config`, `owner`, `tenant_id` and `visibility`
  are never defaulted, since a default would change what the session connects to
  or who reads it: without one, `bad session: <key>`. A `tenant_id` is null or
  the id of a tenant as it is written.
- Every key present is of its JSON type (`bad session: <key>`); `login` and
  `screen` have exactly their keys, with int64 numbers; `scrollback` is a list
  of strings; `saved_at` and `ended_at` are finite and not negative.

Bytes that are not one JSON object (not UTF-8, `NaN`, nested past the parser)
are `not an object`. Any other refusal is a reason with no file content in it
(`session id is not the file's name`, `owned by another user`, `not a regular
file`, `too large` past 16 MiB, `cannot open: ELOOP` for a symlink, `cannot
read: EIO` on a failing disk, by errno name in both ports), logged as
`capture_state_file_ignored` and skipped; a previous session's read answers
it 404, as a file gone since it was listed. The file is opened without
following a symlink and without blocking, so a FIFO is refused rather than
waited on.

- With `persist_capture`, the definition is written on create, update and mode
  change (in Go outside the registry's and the store's locks, in order per
  session); the screen on the recording's settle trigger, as a second sink that
  runs with no recording and past its quota, at most once a second and only
  when it changed; and once more as the session stops.
- At startup, after the control plane's migration and before sessions
  auto-start, each live file is re-created under its id, definition and
  recording instance (its recording is kept), and its first connector is
  painted with the saved screen, CRLF for LF, which also stands in for the
  output since the last clear on a resize. The screen stays pending until a
  start succeeds, so a first start that fails leaves it for the retry. The
  scrollback kept so far carries over every start, a stop and start in this
  process as much as a restart. Its socket must pass the
  confinement PAM's open applies, and its login's pid must still report the
  start ticks the id names; otherwise it ends.
- With `previous_keep_days` above 0, a session that ends (PAM close, `DELETE`,
  or found gone at startup, dated by its last save) is kept with its last
  screen and up to `previous_scrollback_lines` rows of scrollback, the rows
  that scrolled off the top of the main screen (none from the alternate
  screen, or from a region that starts lower down). One that ended longer ago
  than its days (a login gone during a long downtime) is not written. Pruned
  past its days at startup and hourly, and past 20 per owner of a tenant, the newest kept;
  a definition with no owner counts against the PAM user its id names. With 0
  the file is deleted.
- An admin can change a previous session's `owner` and `visibility` with
  `PATCH /api/previous-sessions/{id}` (Python, Go, Rust and TypeScript). The record is rewritten
  in place, atomically, with its screen, scrollback and `ended_at` kept, and
  counts against its new owner's 20 from then on: if that owner already has 20
  newer ones, this record is the one pruned.
- A capture socket takes over only a stale socket at its path: both ports
  probe it first (`lstat`, then a connect, in Python on a thread so the loop
  is not held) and remove it only when the connect is refused. One something still listens on, another session's, is left and
  the bind fails (`capture socket is in use: <path>` in Python, `EADDRINUSE`),
  as is one that does not say (another error, or no answer in time); a file
  that is not a socket is left for the bind to refuse.

## Login record (adoption)

When uterm restarts, a live SSH login is still alive but uterm's in-memory
session registry is gone. `restore_capture_sessions` re-creates sessions uterm
persisted itself; the adoption scan covers logins uterm never heard of — the
ones that opened while uterm was down.

### The login record file

In `mode=capture`, before notifying, `pam_uterm` writes the open event's JSON
line (the same bytes, `start_ticks` and `ssh_auth_info` included) to:

```
<cap_dir>/uterm-cap-<pid>.login
```

Created as root with `O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC`, mode `0640`, its
group inherited from the setgid capture directory. A file already at that path
(a pid reused after a crash) is unlinked first. `pam_sm_close_session` unlinks
it. Records live in `/run` and vanish at reboot.

The `<pid>` is the PAM process's pid (the process that ran PAM). The JSON line
is the same one sent to the notify socket — same fields, same escaping, same
newline terminator.

### The startup scan

At startup, after `restore_capture_sessions` and before sessions auto-start,
uterm lists `uterm-cap-*.login` in the capture directory
(`pam.capture_socket_dir`, else the notify socket's directory) when
`pam.mode = "capture"`. The directory must be owned by root or by uterm's own
user and not be world-writable (its group may write), or nothing in it is
read. Each record is trusted no further than a PAM event, and less than a file
uterm wrote itself:

1. Opened with `O_NOFOLLOW|O_NONBLOCK` in the directory that was checked, and
   judged on the open descriptor: a regular file, owned by uid 0, not group- or
   world-writable, at most 16 KiB. A capture-group member can create files in
   the directory but cannot create one owned by root.
2. Parsed as a `PamEvent` with `event: open`, `mode: capture`; its `pid` must be
   the one in its name, and its `capture_socket` exactly
   `<dir>/uterm-cap-<pid>.sock`, confined to the capture directory.
3. Its `start_ticks` must be present and equal what `/proc/<pid>/stat` reports
   now. No start ticks, no adoption: a random-tag id cannot be proven.
4. Its id (`pam-<user>-capture-<pid>-<start_ticks>`) must not already be in the
   registry. A session `persist_capture` restored is left as restored, with its
   screen, owner and recording.

A record that passes is handled as PAM's open would have been: the same
`_on_open` path, so the session is created with decision 1's owner (the hook is
called with `adopted: true`). A record that fails is logged once at debug (a
dead login's leftover is normal after an sshd crash) or at warning (wrong
owner, wrong shape, socket not confined) and left alone: uterm cannot remove a
root-owned file from a sticky directory, and should not.

The scan runs once, at startup. Adoption does not require `persist_capture`:
without it, adoption alone re-creates every live login's session after a
restart, without its screen. The `sessions.capture.adopt` feature in
`/api/health` advertises it is in effect.

### Who reconnects

An adopted session binds the capture socket; a producer has to connect to it.
A supervisor retries until it can. The shim connects once, at process start, so
a shim-captured login that opened while uterm was down stays uncaptured:
adoption makes its session, and the session shows nothing until the login ends.
That is unchanged from today — the shim has no reconnect logic (C9).

## Health checks

Unauthenticated endpoints for load balancers, orchestrators, and monitoring.

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| `GET /api/health` | served (no auth) | served (no auth) |
| Response: `status` | `"ok"` or `"unavailable"` | `"ok"` (via `ok: true`) |
| Response: `version` | package version string | not included |
| Response: `uptime_s` | seconds since server start | not included |
| Response: `active_sessions` | count from session registry | not included |
| Response: `control_plane_backend` | `"memory"` or `"sqlite"` | not included |
| Response: `features` | `["viewers.revoke.subject"]` when ready (also Go, C#, TS, Rust): optional behaviour a client cannot otherwise detect; absent from the 503 answers. All five hosted servers add `sessions.capture.persist` when `session_persistence.persist_capture` is on, `sessions.previous` and `sessions.previous.owner` when `session_persistence.previous_keep_days` is above 0, and `capture.socket_mode` when `pam.capture_socket_mode` is `0o660` | not included |
| `GET /healthz` | served (minimal, no deps) | unsupported |
| Auth required | no | no |

## Security headers

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| `security.mode` | `"strict"` / `"dev"` (SecurityConfig) | `SECURITY_MODE` env var |
| Content-Security-Policy | strict: full CSP; dev: not set | same |
| Strict-Transport-Security | strict: `max-age=63072000; includeSubDomains`; dev: not set | same |
| X-Frame-Options | strict: `DENY`; dev: not set | same |
| X-Content-Type-Options | always `nosniff` | same |
| Referrer-Policy | strict: `strict-origin-when-cross-origin`; dev: not set | same |
| Permissions-Policy | strict: `camera=(), microphone=(), geolocation=()`; dev: not set | same |
| Per-header override | config field (None=default, ""=suppress, "value"=custom) | env var (same semantics) |
| SRI on CDN assets | `integrity` + `crossorigin` on all jsdelivr script/link tags | same |
| WebSocket 101 bypass | headers not applied to WS upgrades | same |

## DeckMux (collaborative presence)

Set `presence: true` on a session to share a participant roster and coordinate
turns. Defined sessions default to private participation with presence off.
Watch-only links receive no roster. Taking a turn leaves access checks, input
mode and the hijack lease in force.

A participant can request an unclaimed turn, release their own turn, or wait
behind the current holder. With waiters, the holder gets a warning up to ten
seconds before the idle timeout. Typing restarts the timer. Set
`auto_transfer_idle_s` to zero to disable automatic handover. The default
is 30 seconds.

Each waiting tab can queue up to 256 characters. Only that tab receives its
queued text. The default `keystroke_queue: display` shows control characters
as symbols. With `keystroke_queue: replay` the browser asks for confirmation
before sending the queued input through the usual input path. Declining
discards it. Set `keystroke_replay_confirm: false` only if automatic replay
is appropriate even when the terminal prompt may have changed. Disconnecting
discards queued text. Worker hibernation also clears pending turns and text.

On the server, `user_id` is the tenant, a slash and the subject of whoever signed in
(`acme/alice`; `/alice` for somebody without a tenant), and `name` is what to show. It
is one person however many tabs they have. A browser without an identity gets an id of
its own. The Worker names connections, not people.

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| Session config: `presence` | `SessionDefinition.presence` | KV session entry |
| `presence_update` relay | TermHub broadcast | DO broadcast |
| `presence_sync` on join | sent from hub mixin | sent from DO |
| `presence_leave` on disconnect | sent from hub mixin | sent from DO |
| `control_request` / `control_transfer` | Advisory turn per session | Advisory turn per Durable Object |
| Auto-transfer (idle owner) | background check in hub | event-driven in DO |
| Keystroke queue | in-memory buffer | in-memory buffer |
| Hibernation recovery | N/A (always running) | ephemeral re-announce |
| Identity (JWT users) | from principal claims | from JWT claims |
| Identity (anonymous) | deterministic adjective+animal | same |
| Edge indicators | frontend-only | same |
| Name labels toggle | frontend-only | same |

### DeckMux message types

| Direction | Type | Payload |
|---|---|---|
| Browser -> Server | `presence_update` | `scroll_line`, `scroll_range`, `selection`, `pin`, `typing` |
| Browser -> Server | `queued_input` | `keys` (buffered keystrokes from non-owner) |
| Browser -> Server | `control_request` | No additional fields |
| Server -> Browser | `presence_update` | `user_id`, `name`, `color`, `role`, scroll/selection/pin state |
| Server -> Browser | `presence_sync` | `users` (full state array), `config`; `your_id` (which of them the browser is) in the one it gets as it connects |
| Server -> Browser | `presence_leave` | `user_id` |
| Server -> Browser | `control_transfer` | `from_user_id`, `to_user_id`, `reason`, `queued_keys` |
| Server -> Browser | `auto_transfer_warning` | `from_user_id`, `to_user_id`, `seconds_remaining` |

A `control_transfer` announces the new owner. An empty `to_user_id` means
the turn is free. Manual changes use `handover` and idle transfers use
`auto_idle`. Other participants receive an empty `queued_keys` field.

All messages use the existing control channel (DLE+STX JSON framing). 200ms client-side debounce on presence updates. The deckmux module is part of the `provide-uterm` core package.

## Accuracy note

This document describes the intended public contract. It does not mean every
backend edge case is perfectly identical today. In particular, verify auth and
lease-validation behavior against current tests before treating the two
backends as interchangeable for security-sensitive flows.
