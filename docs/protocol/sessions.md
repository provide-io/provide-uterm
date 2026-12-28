# Session control and collaboration

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

Use the browser hello to select the control protocol. A collaborative turn coordinates participants. A hijack lease controls access.

[Hijack control](#hijack-control) · [Session resumption](#session-resumption) · [Client behavior contract](#client-behavior-contract) · [DeckMux (collaborative presence)](#deckmux-collaborative-presence) · [Multi-session fan-out](#multi-session-fan-out) · [Hosted SSH terminal encoding](#hosted-ssh-terminal-encoding) · [Logging in through an SSH gateway](#logging-in-through-an-ssh-gateway)

## Hijack control

Read the capability flags on each connection. The Worker omits the MCP and
VNC flags. Clients should treat missing flags as false. The C# browser hello
advertises MCP as false even though operators can use its six lease tools
on a separate WebSocket. See the [hello defaults](../../spec/behavior.json).

| Capability | Hosted servers | Cloudflare backend |
|---|---|---|
| `hello.hijack_control` | `ws` | `ws` |
| `hello.hijack_step_supported` | `true` | `true` |
| `hello.mcp_supported` | `false` in C#, `true` elsewhere | key omitted |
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

Python, Rust, Go and TypeScript share the [MCP wire corpus](../../packages/provide-uterm-ts/testdata/mcpwire_golden.json).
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

All five servers support REST and browser fan-out, parallel and sequential
collection, and divergence reporting. A policy error fails closed. See
[authorization and approval rules](../security-language-parity.md#fan-out-authorization-and-governance).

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
[`docs/decisions/ard-ssh-gateway-login.md`](../decisions/ard-ssh-gateway-login.md). A server without
`[[auth.gateways]]` has none of these routes, and neither has the Cloudflare
Worker ([row 24](../cloudflare-divergence-matrix.md)).

| Route | Credential | Answer |
|---|---|---|
| `POST /api/gateway/key` | pass, `act` `key` | `{"known": bool}` |
| `GET /api/gateway/sessions` | pass, `act` `sessions` | `subject`, `role`, `sessions` |
| `WS /ws/browser/{id}/term` | pass, `act` `open`, `sid` | the terminal; closed with 4403 when the key ends |
| `GET`, `POST /api/ssh-keys`, `DELETE /api/ssh-keys/{fingerprint}` | an ordinary login | the registered keys |
| `GET /app/ssh-keys` | any login | the page for one's own keys, or where it is with another `ui.app_path` |

A pass is `Authorization: UtermGateway TOKEN`; the corpora are `gatewaypass`,
`sshkeys` and `gatewaylogin`.
