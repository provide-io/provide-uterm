<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# TypeScript port roadmap

Tracks `packages/provide-uterm-ts`, a high-coverage `partial` runtime port of
the platform, towards feature parity with the Python reference and the Go and
C# ports. A completed library is not automatically an integrated server
surface, and this port is **not** one of the served server backends — those are
Python (FastAPI), Go, C#, Rust, and Cloudflare.

**Label vocabulary** — `served`, `unserved`, `unsupported`, `partial`, `N/A`
are defined once in [`docs/parity-labels.md`](./parity-labels.md).

Last updated: 2026-12-25.

## Contract

Every module is ported test-first against a committed differential corpus
generated from CPython. See `packages/provide-uterm-ts/README.md` for the
workflow and `.ci/check_goldens.sh` for the drift gate that keeps the
corpora honest. That gate covers every port, not just this one.

Definition of done for a module:

1. A `testdata/gen_<name>_golden.py` generator recording CPython behaviour.
2. Tests written against a throwing stub and observed failing on behaviour.
3. Implementation, then 100% line/branch/function coverage.
4. `tsc` 7 strict clean, biome clean, corpus drift check clean.
5. Any dialect divergence recorded as an executable assertion, not a comment.

## Integrated runtime status

The package has many completed, differential-tested libraries, including the
foundation, wire-format, terminal, policy, hub, connector, gateway,
authentication, and configuration layers listed below. The running Node server
currently exposes only seven capabilities from the shared HTTP registry:

| Capability | Route |
|---|---|
| `sessions.list` | `GET /api/sessions` |
| `sessions.get` | `GET /api/sessions/{session_id}` |
| `sessions.snapshot` | `GET /api/sessions/{session_id}/snapshot` |
| `sessions.set_mode` | `POST /api/sessions/{session_id}/mode` |
| `sessions.recording` | `GET /api/sessions/{session_id}/recording` |
| `sessions.recording_entries` | `GET /api/sessions/{session_id}/recording/entries` |
| `sessions.recording_download` | `GET /api/sessions/{session_id}/recording/download` |

Operational probes (`/api/health`, `/healthz`, `/readyz`) and the REST hijack
lease actions with their per-address rate limits, viewer revocation, and the
approval routes are also served. That does not close the server port: session
writes and remaining lifecycle/data routes, the hijack events poll, and
browser/worker WebSockets remain outstanding. Every setting of the shared
configuration is applied, refused at startup, or warned about there
(`src/server/setting-support-table.ts`); the package README lists the refused
ones.

## Runtime dependencies

Approved 2026-07-28. Each unblocks a subsystem that cannot be written against
the standard library alone.

| Package | Subsystem | Note |
|---|---|---|
| `ws` | WebSocket server | Node has a WebSocket *client* but no server |
| `ssh2` | SSH transport and gateway | |
| `@modelcontextprotocol/sdk` | MCP tools | The protocol's own SDK |
| `smol-toml` | TOML server config | Spec-complete and dependency-free |
| `node-pty` (approved 2026-07-29) | PTY connector | Native. npm extracts its `spawn-helper` without the execute bit, so every spawn fails with `posix_spawnp failed`; `npm run ensure:pty` (also a `pretest`) restores it |
| `react` / `react-dom` (19) | React bindings | The goal names React. Kept off the default entry, so a CLI or a worker never loads a user-interface library; reachable as `provide-uterm-ts/react` |
| `@noble/hashes` | Tunnel token hashing | Node's `createHash` offers only BLAKE2b-512, and truncating it gives a different digest — BLAKE2b mixes the output length into its parameter block. Audited and dependency-free |

These are Node-facing. Nothing a Cloudflare Worker imports may reach them —
the same bar `api-routes` already meets for the browser SPA.

**No HTTP router.** An earlier revision of this file recommended `hono`. That
recommendation is withdrawn: this port now has `api-routes`, which matches a
method and path to an operation, extracts the parameters and reports the
allowed methods for a 405. That is what the router would have been used for,
and it is the table both Python backends already dispatch from. Adding a
second router would mean two sources of truth for the same routes, which is
exactly what the shared contract exists to prevent. Node's `http` and a
Worker's `fetch` each hand over a method and a URL; the registry does the
rest.

**VNC** stays hand-rolled — there is no server-side RFB package worth taking,
and the Go and C# ports hand-roll it too.

**Tunnel token hashing is resolved — no dependency needed.** The Durable
Object authenticates share and control cookies against stored
`blake2b(digest_size=32)` digests. Node's `crypto` exposes BLAKE2b only as
`blake2b512`, and truncating that is *not* the same value — the digest length
is part of BLAKE2b's parameter block, so the two disagree from the first byte.
`pycompat/blake2b` implements RFC 7693 with a configurable output length and
is pinned against CPython for eighteen inputs, including either side of the
128-byte block boundary. `serverauth/token-hash` is the store on top of it.

**`node-pty` is approved and working** (2026-07-29). npm extracts its
prebuilt `spawn-helper` without the execute bit, so every spawn failed with
`posix_spawnp failed` — a message that names nothing. `packages/provide-uterm-ts/scripts/ensure-pty-helper.mjs` restores it; it runs
as `pretest` and can be run directly with `npm run ensure:pty`. It is
idempotent and silent when there is nothing to do.

**React.** There is no React anywhere in the reference: the Python frontend
is vanilla TypeScript with xterm.js, and neither the Go nor the C# port has a
frontend at all. So `src/react` is not ported from anything — it is new work,
written to reproduce the existing frontend's *behaviour* over the frames and
control channel already ported here, and tested on its own terms rather than
against a corpus that cannot exist. It is the only part of the package that
needs a DOM, and it is deliberately not re-exported from the default entry.

Ordered bottom-up by dependency. The Python column names the reference
module; the Go column names the sibling package for cross-checking.

### Foundation

| Module | Python | Go | Status |
|---|---|---|---|
| `pycompat` | — (CPython semantics) | — | **done** — json, re, rounding, str, statistics, difflib, int, ipaddress, blake2b |
| `defaults` | `defaults` | `defaults` | **done** |
| `colors` | `colors` | `colors` | **done** |
| `sanitizer` | `sanitizer` | `sanitizer` | **done** |
| `redaction` | `redaction` | `redaction` | **done** |
| `filters` | `filters` | `filters` | **done** |
| `control-channel` | `control_channel`, `ws_bytes` | `controlchannel` | **done** |
| `line-editor` | `line_editor` | `lineeditor` | **done** |
| `channels` | `channels` | `channels` | **done** |
| `file-io` | `file_io` | `fileio` | **done** |
| `ansi` | `ansi`, `_ansi_dialects` | `ansi` | **done** |
| `screen` | `screen` | `screen` | **done** |
| `policy` | `bridge/policy` | `policy` | **done** — held to `spec/behavior_vectors.json`, the same 48 cases as Python, Go and C# |
| `replay` | `replay` | `replay` | **done** — the raw-stream rebuild and the log viewer, with its frame selection and delay schedule |

### Wire formats

| Module | Python | Go | Status |
|---|---|---|---|
| `ctrlmsg` | `control_channel_builders`, `control_channel_patterns` | `ctrlmsg` | **done** |
| `frames` | `bridge/schemas`, server `bridge/frames` | `frames` | **done** |
| `recording` | `recording` | `recording` | **done** |
| `session-logger` | `session_logger` | `sessionlogger` | **done** |

`ctrlmsg` carries the HMAC identity signature, which is taken over
CPython-canonical JSON, so the float divergence recorded in the
control-channel corpus is not acceptable there. `pycompat/json.ts` supplies
the exact serialisation; the signed identity frames in the `ctrlmsg` corpus must
match CPython byte for byte. The signed text is defined in
[`docs/protocol-matrix.md`](./protocol-matrix.md#identity-frame-signature).

### Terminal

| Module | Python | Go | Status |
|---|---|---|---|
| `vt` | pyte (dependency) | `vt` | **done** |
| `emulator` | `emulator` | `emulator` | **done** |
| `render` | `render` | `render` | **done** — SGR row rendering, the colour palettes with their quantisers, the structured segment stream, and image-to-terminal-art rendering. Decoding an image is the caller's: the reference takes it from PIL, and this takes pixels from whatever the caller has |
| `detection` | `detection` | `detection` | **done** — screen buffer, input-type heuristic, prompt detector (compilation, two-pass matching, exclusions, the cursor heuristic and its fallback, fingerprinting), rule schema, key-value extractor, flow controller, rule loader, engine and screen saver |
| `deckmux` | `deckmux` | `deckmux` | **complete** — protocol, presence store, control transfer, derived names/colours, edge geometry, SSH identity bridge and the presence service. `_hub_mixin.py` is deliberately not ported: it owns no state and exists only to keep Python call sites working (the mixin shape, monkey-patched `deckmux_*` test hooks, and the legacy `hub._presence_stores` attribute names). Go and C# both skip it too — `packages/provide-uterm-go/deckmux/` is exactly the same seven modules — so a hub composes `DeckMuxPresence` directly |
| `annotation` | `provide-uterm-annotation` | `annotation` | **done** — the 20 built-in rules, the detector and the streaming boundary carry |

### Session and transport

| Module | Python | Go | Status |
|---|---|---|---|
| `session` | `io`, `expect`, protocols | `session` | **done** — guarded sends, prompt waiting, input dispatch, bounded capture, the transport session and the telnet/websocket adapters |
| `termsession` | `transport_session`, `telnet_session`, `ws_session` | `termsession` | **done** — lives in `session`: the transport session with its change counter and capture, the telnet and WebSocket sessions with their encodings, `sendExpect`, and the `connectTelnet`/`connectWs` factories. Opening the socket is the caller's, so the same code runs in a browser, a Worker or Node |
| `transports` | client `transports/*` | `transports` | **partial** — the transport interface, telnet RFC 854 framing and negotiation, the reconnect budget/backoff and the reconnecting session's full ordering — the dead socket closed before the backoff, the new session live before the reconnect hook, and the two exhaustion messages kept apart — the WebSocket client, the chaos wrapper, the full RFC 854 telnet client, the SSH session stream adapters, and the SSH server's admission rules — the loopback-bind test, the refusal to start unauthenticated on a routable address, the host-key permission check and the per-address connection cap — and the telnet server itself: the opening preamble that claims echo and full duplex, turns the client's own line editing off and asks for the window size, then a real listener that greets before it hands over, closes the connection however the handler ended, keeps clients apart and reports a bind failure rather than hanging on it |
| `egress` | server `egress`, `_net` | (inside `connectors`) | **done** — metadata always blocked, embedded-IPv4 wrappers decoded, resolution failures fail closed |
| `connectors` | server `connectors/*` | `connectors` | **done** — the registry, the connector interface, the reference shell connector, and the telnet, WebSocket and SSH connectors with their closed settings, shared overlay, post-connect address guards and, for SSH, mandatory host-key verification. The transport each one drives is injected, so a caller supplies the socket |
| `pty` | platform PTY connector | `pty` | **done** — every guard that runs before the operating system is touched (null bytes, absolute paths, the `=` in an environment key, socket paths) and the uid map with its refusal of uid/gid 0; PAM notification events with their parsing, line cap and peer-uid rule; the capture socket's frame reader with its before-the-read length cap and its drop-oldest queue; and the connector itself — validation before any state is kept, the hijack pause and the backpressure signal kept apart, the buffer capped from the end, incremental decoding that survives a `clear`, and the end of the child noticed however it arrives. A real `node-pty` terminal sits behind the same interface the corpus drove, and is exercised live |
| `embed` | `embed` | `embed` | **partial** — the client filter, the interceptor verdicts, the telnet policy and the upstream stream parser; the session and hub outstanding |

### Control plane and hub

| Module | Python | Go | Status |
|---|---|---|---|
| `auth` | `auth` | `auth` | **done** — OpenSSH fingerprints, the authorized_keys grammar, and both reference resolvers |
| `serverauth` | server `auth*`, `webhook*`, `api_keys`, `dev_idp` | `serverauth` | **partial** — webhook signing, the RBAC allow-list, the API-key store, the tunnel token hash, and now the whole `jwt`-mode identity path: the HS256 verifier written out rather than taken from a library (because the *refusals* are the contract — expired, signed by somebody else, minted for another audience, carrying an algorithm the deployment did not allow, and each of the ways a segment can be malformed, in the order PyJWT reaches them), the bearer-header grammar, roles and scopes read off a claim set through the allow-list, and the `dev_token` stub IdP — which mints an HS256 secret and a real JWT and then rewrites the config to `jwt`, so a port cannot pass the live matrix by recognising its own token instead of verifying it. The `header`, `api_key` and `webhook` modes outstanding |
| `serverconfig` | server `config*`, `profiles` | `serverconfig` | **partial** — the outbound-URL guard, mount-path normalisation, every cross-field validator, TOML loading with its structural pass and relative-path resolution, the whole default configuration, the security-posture report, the security response headers, the saved connection profiles with their mutable-field allow-list, every field's own type, choice set and refusal of names nobody defined, and the session definitions with their identifier pattern, connector-type registry and connector-config fold — **complete** apart from date-time parsing (see the divergences below) |
| `controlplane` | `control/plane` (+ memory/sqlite/bootstrap) | `controlplane` | **partial** — the record types, the in-memory backend with its optimistic concurrency, the reaper, the audit head and the bootstrap; the SQLite backend outstanding |
| `hub` | server `bridge/hub` (nine services) | `hub` | **done** — all nine services, plus the state model, frame encoders and builders, float coercion, prompt guards and the regex-safety validator |
| `bridge` | `bridge` worker side | `bridge` | **done** — authorization matrix, hijack coordinator, protocol contract, hijackable primitives, the worker link and the hello protocol-range reader |
| `fanout` | server `bridge/fanout` | `fanout` | **done** — divergence detection, group records, the in-memory store, the output collector, the controller and the REST routes |
| `graphical` | graphical target registry | `graphical` | **done** — the definition and its validation, both endpoint grammars, the tenant scope, secret stripping, the wire shape and the whole in-memory registry |
| `gui` | `vnc`, GUI ops | `gui` | **done** — the framebuffer with its dimension cap, the in-memory console, the PNG encoder byte-for-byte, and all six `/gui/` handlers with their capability, tenant-scope and lease-ownership gates; a target that asks for TLS is dialled over TLS, verified unless the target says otherwise. The Node server mounts none of them |

### Server and edge

| Module | Python | Go | Status |
|---|---|---|---|
| `api-routes` | `api_routes` (the shared HTTP contract) | — | **done** — the whole table, template validation, shadowing detection, matching and the capability check |
| `server` | server `routes/*`, `app/*`, `runtime`, `bridge/routes/rest`, `app/hub_authz` | `server` | **partial** — binding the shared contract to a backend's handlers, with its capability and role-guard validation and a framework-neutral dispatcher; and a **runnable server**: the health, liveness and readiness endpoints with their two 503s and CPython's own rounding of the uptime, the RBAC decisions (`ROLE_CAPABILITIES`, the scope narrowing, the session-scoped admin grant that is deliberately not a global one, `can_read_session` and `can_mutate_session` — which is deliberately *not* symmetric with the read, because visibility says who may watch and never who may change), the session store with its list narrowing, ordering and paging, the session status object field for field, the bootstrap that stands the stub IdP up and refuses `dev_token` on anything but loopback, and the whole request path — route before authenticate, authenticate before existence, one refusal for both ways of failing to authenticate. Held to `serverhttp_golden`, which is what the reference FastAPI server answered on a real socket. **The hub is now composed** (`session-hub.ts`: all nine services wired to each other, plus the `append_event` / `send_worker` / `set_input_mode` / `update_last_snapshot` / `prune_if_idle` / `force_release_hijack` methods the reference keeps on the composed hub) and **a started session attaches to it as a real worker** (`worker-attach.ts`: the ported `WorkerLink` on one side, a `ControlFrameDecoder` on the other, joined in-process where the reference loops back over its own WebSocket) — so `connected` now means what it means there. On top of that: `GET /api/sessions/{id}/snapshot`, `POST /api/sessions/{id}/mode`, and the whole REST lease family — `acquire`, `heartbeat`, `snapshot`, `send`, `step`, `release` — behind the `hub_authz` gate, with **both** refusal envelopes kept apart (`detail` from the gate, `error` from the lease). Held to `serverhijack_golden`, a 29-probe *sequence* recorded in order off the running reference with its worker attached. The write half of the session family (`create`, `update`, `delete`, `bulk_delete`), the remaining lifecycle and data sub-routes, the hijack events poll and the WebSocket surfaces are outstanding |
| `client` | client `hijack`, `control_ws` | `client` | **done** — the control-channel socket (which of terminal bytes and control frames a payload becomes, the name bytes get back depending on which end is listening, the refusal of a bare JSON object, of a binary payload, and of a truncated frame) and the hijack client: its two guards — an identifier is one safe path segment or it is refused, and nothing whose key looks like a secret is ever written to a log — and its whole request surface, every method, path and body driven against the reference with the transport replaced by a recorder |
| `gateway` | server `gateway` | `gateway` | **done** — the SSH server's security policy (loopback bind test, host-key permissions, per-IP limits, permissive-auth refusal), the host-key store (including an OpenSSH ed25519 encoder written from the format, because Node emits only PKCS#8), the SSH server, the WebSocket server, the telnet gateway's IAC negotiation, and the telnet listener itself with its refusal to bind anywhere but loopback without an explicit opt-in. All three servers are stood up on an ephemeral port and connected to for real |
| `tunnel` | `tunnel`, `tunnel_invites`, `pam_tunnel` | `tunnel` | **partial** — the one-time invite bootstrap (a store keyed by digests, an invite spent whether or not redeeming it worked, a life of five minutes or the tunnel's own, and the session checked against the caller's) and the BLAKE2b-256 token hashing under it, plus the wire format — two header bytes and a payload, with control messages on channel zero as compact ASCII-escaped JSON that must name a type. The tunnel transport itself and `pam_tunnel` outstanding |
| `tunnelclient` | share/inspect client | `tunnelclient` | **partial** — HTTP request interception: the denylist that stops an operator's rewrite touching hop-by-hop, framing or identity headers (matched without regard to case), the decision parser with its fall back to forwarding and its refusal of a body it would have to guess at, and the gate — a paused request released the configured way rather than left hanging, the first decision standing against a second, and everything released at once on shutdown. The proxy's reporting: a body carried only when it is worth reading — something binary reported by size alone, since a megabyte of base64 nobody can read is a megabyte spent, and something too large marked truncated — with the content type read as the type alone, and the one-line log with its direction, its round-to-even duration and its mark on a failure at the far end. and the tunnel transport itself: the frames a worker puts on the wire — an `open` naming the terminal's size, data on a channel, a resize, an end-of-file — the token carried as a bearer header rather than in the address, a refusal to send anything before there is a connection, and a reconnect that waits before each attempt on a schedule that saturates |
| `vnc` | `vnc` | `vnc` | **done** — the RFB client-input filter, which is the boundary that stops a viewer typing into a session it may only watch, and the human relay with its four orderings: the update driver waits for the client's first request, every write upstream is serialised, teardown stops the driver first, and a shutdown race is reported rather than raised. A live session supplies an asynchronous input filter (and writes through the relay's own `write`); the bundled filter is synchronous and suits a buffered source |
| `shell` | `shell` | `shell` | **done** — the terminal output formatting (messages, labelled values, fixed-width tables) and the command dispatcher: a command is the first word lowercased, everything after it is one argument, an empty line and a bare interrupt are a prompt rather than an error, and a line naming nothing says so and says where to look. The commands that reach outside are supplied by the host rather than built in, so a runtime without one refuses it by name instead of pretending. Image rendering is re-exported from `render`. Its Python evaluation sandbox is **not planned** and is the reason `py` is a host-supplied command here: restricting Python builtins has no counterpart on this runtime, and inventing an evaluation sandbox rather than porting one would be a new security surface wearing a port's clothes |
| `manager` | External Management Tier | `manager` | **partial** — the token boundary: the operator/worker privilege split, the per-agent HMAC derivation that binds a worker's token to the agent id in its path (so one compromised worker cannot report as, or register over, any other), the fully-anchored self-report routes, the fleet-token backward-compatibility setting, token extraction from a bearer header, an api-token header or a WebSocket query, and the two refusal shapes. and the timeseries reader: where the current run starts (a sharp fall in turns, by a share *and* a floor, or the agents going from some to none) and what a malformed line does, which is nothing — a reader that failed on one bad line would lose every good one behind it. and the two supervision decisions that bound what a compromised worker can do: a worker never inherits the operator token — where a fleet secret is configured its environment gets one derived from that secret and bound to its own agent id, and the raw secret is stripped whether one is configured or not — and every agent gets a name nobody else holds, taken past the highest already known rather than into the first gap. The routes and the spawning itself outstanding |
| `mcp` | client `ai`/MCP (28 tools) | `mcp` | **partial** — the role ladder and the per-tool policy table, `session_create`'s argument checks (connector allowlist, port range, vetted URL schemes, and the internal-host guard applied to the host *inside* a URL as well as beside it), what a model is shown (a snapshot's three shapes, two of which strip ANSI), and the authorization chokepoint every call passes through: judged on the best of several roles, a principal resolved from the request before the server's default, a lookup that fails treated as having said nothing, and a tool with no policy refused before a principal is even resolved. Also the input guards every tool funnels caller-supplied input through — the structural ReDoS denylist with its length cap, and the `invalid_pattern`/`invalid_id` refusal contracts — and all twenty-eight tool bodies (with `pycompat`'s `pyStr`, so a screen rendered before matching reads as the reference reads it) — the ten hijack and control tools, the eleven session, fan-out and annotation tools with their clamps and their pattern re-check, and the seven that reach a graphical console — each validating before it reaches and folding whatever the client says into one answer shape. The earlier "twenty-nine" was an off-by-one in this row's own sub-count, not a TypeScript-only extra tool: `callHijackTool` and `callSessionTool` (`src/mcp/hijack-tools.ts`, `src/mcp/session-tools.ts`) dispatch exactly the reference's 28 tool names, no more and no fewer |
| `audit` | server `audit_chain` | — | **done** — the tamper-evident chain: the canonical form a record's hash is taken over, and a verifier that catches a record altered, removed, inserted or reordered, and — given the head somebody remembers — the end cut off, which nothing inside the log can show |
| `cli` | server CLI (`uterm`) | `cli` | **partial** — `uterm share`'s decisions: where the bearer token comes from (flag, named file, default file, nothing), what the session is called, where the WebSocket is once the server's answer is resolved against the server it came from, what is printed, and the bridge that carries bytes both ways until either side closes. and `uterm audit verify`, which is the chain above with a usage rule: a head is a pair, so naming one half of it without the other is an error rather than half a check. and `uterm watch`'s argument, which takes a link or an identifier: the tunnel is read out of the path and never out of the query, so a link whose path names nothing and whose query names a tunnel is not followed to it. and `uterm inspect`'s decisions: where the WebSocket is, a session named after the port being inspected when nobody named it, the tunnel named by whichever field the server used, and what is printed — including that interception is on, since a proxy that pauses requests looks exactly like one that has hung. `uterm tunnel` outstanding |
| `cloudflare` | `provide-uterm-cloudflare` (53 files, ~8.3k lines) | — | **partial** — the Worker configuration with its startup refusals, the KV session registry, and the whole Durable Object state store (schema, session metadata, invite state, lease state, snapshots, event log, recording view, webhooks and resume tokens); the session runtime's flow controller, its WebSocket attachment reading, webhook secret encryption, the polling server-sent-events endpoint, the whole JWT auth path (token splitting, JWKS key choice and its caching endpoint, standard-claim validation, RS256 signature verification, role derivation, principal derivation and token extraction), the session runtime's own auth (share-cookie roles with their expiry and address binding, and the owner elevation), its socket registry, and how it frames what it sends; the Worker entry, the rest of the session runtime, transport, auth and routes outstanding |

#### Cloudflare Durable Objects

Python-only: neither the Go nor the C# port has any Cloudflare surface, so
this is a place where TypeScript lags the *reference* rather than its
siblings. The Python package covers the Worker entry point, the Durable
Object adapter (`do/ushell.py` with its persistence, SSE and webhook
helpers), the CF transport, JWT auth, route definitions and UI assets.

**This is additive.** The Python Worker stays exactly as it is — same
deployment, same vendored `python_modules`, same `.ci/vendor_cf_worker.sh` and
its CI guard. The TypeScript implementation is a second, independent one at
parity with it, not a migration path away from it. Nothing about the existing
Worker changes.

It needs no new runtime dependency: the Workers types are dev-only
(`@cloudflare/workers-types`) and `wrangler` is already in the repo.

Sized as a large unit — comparable to the hub — and worth taking as one
subsystem rather than in pieces, because the Worker entry, the DO and the
transport only make sense together. Parity is measured the same way as
everywhere else in this port: a differential corpus recorded from the Python
implementation, so the two answer identically on the same input.

### Browser

The existing `provide-uterm-frontend` (lit widgets) and `provide-uterm-app`
(React SPA) stay where they are. Two tasks belong to this port:

| Task | Status |
|---|---|
| Move both browser workspaces onto TypeScript 7 | **done** |
| React SPA covers every bootstrapped page kind | **done** |
| SPA consumes `provide-uterm-ts` rather than restating it | **started** — its API paths and methods now come from the shared route table |
| Port the two standalone lit entry points to React | not planned — see below |

The SPA depends on `provide-uterm-ts` as a workspace package and builds every
request from `API_ROUTES`, so a route that moves on the Python side reaches
the browser as a failing test rather than a 404. `api-routes` is deliberately
free of any `pycompat` import for this reason — that package reaches for
Node's `Buffer`, which has no place in a browser bundle. Anything else the
SPA takes from the runtime port has to clear the same bar.

The SPA already handles all six `page_kind` values the server bootstraps:
`connect`, `dashboard`, `inspect`, `operator`, `replay` and `session`. That
was verified by diffing the `case` arms in `App.tsx` against every
`page_kind` literal in the server, not by reading the component tree — an
earlier revision of this file claimed the SPA was incomplete on the strength
of a truncated directory listing, which was simply wrong.

Two lit pages remain outside the SPA on purpose: `vnc.html` and
`panels.html` are separate static entry points with their own bundles, not
routes the bootstrap dispatches to. Folding them into the SPA would mean
loading noVNC and the panel machinery into every page's bundle to serve two
pages that are opened directly. They stay as they are unless the bootstrap
starts routing to them.

### Multi-backend Playwright eligibility

TypeScript must not be added to the Python/Go/C# Playwright backend selector
until the Node server can support the fixtures rather than merely start. The
entry criteria are:

1. Serve authenticated worker WebSockets at `/ws/worker/{worker_id}/term`,
   including attachment to the hub, control-frame decoding, worker state, and
   disconnect cleanup.
2. Serve authenticated browser WebSockets at `/ws/browser/{worker_id}/term`,
   including the `hello` capability frame, terminal/control broadcast,
   browser identity, and disconnect cleanup.
3. Implement the session lifecycle needed by the fixtures: create/configure,
   start/attach, read status, stop/disconnect, and delete, with a test-mode
   credential handoff equivalent to the existing backends.
4. Pass focused live WebSocket and lifecycle integration tests before adding
   `typescript` to `UTERM_TEST_BACKEND` and the multi-backend CI matrix.

Until all four are true, Playwright coverage of the browser packages and the
TypeScript unit/live-client coverage remain useful but are not evidence that
the TypeScript server is backend-equivalent.

## Traps for the modules still to be ported

Found by auditing shipped work against the reference rather than by a failing
test. Neither is a bug in the port today; both are bugs waiting for whoever
writes the module named.

### A lease's expiry is monotonic in memory and wall-clock on disk

`do/persistence.py` converts before saving:

```python
wall_expires = session.lease_expires_at + (time.time() - time.monotonic())
```

`store.saveLease` is faithful to its reference and writes what it is given, so
the conversion is the caller's. A port of `persistence.py` that passes
`session.lease_expires_at` straight through will write a monotonic reading
into a wall-clock column — and monotonic clocks reset per isolate, so every
lease would read as either long expired or far in the future after an
eviction. Nothing in the store's own tests can catch it.

### A presence or broadcast list must come from the runtime, not the registry

`io.py`'s `_all_live_sockets` asks `ctx.getWebSockets()` and falls back to the
in-memory map only when it reports nothing. A Durable Object is resumed with
its sockets still open and its dictionaries empty, so a list built from the
registry alone is empty exactly when it matters.

`socket-registry.ts` was shipped with that bug and fixed in `bdfc05b7`; the
same shape is needed by `broadcast_to_browsers` when `io.py` is ported. The
tests did not catch it because every one of them built the registry up in the
same process that read it — a suite that never resumes a component cannot see
a resumption bug.

### Two config sections are not covered by the structural pass

`config.py`'s `_TABLE_SECTIONS` names ten sections, and the schema has twelve:
`audit` and `governance` are tables but are not in the list. A document writing
one of them as a string therefore gets the schema's complaint about a field
nobody wrote, rather than the friendly `[audit] must be a table (got str)`.

Pinned by a test rather than closed, because closing it would make the port
refuse a message the reference phrases differently — the fix belongs on the
Python side first.

### The VNC human relay has four ordering constraints

`vnc/human_relay.py` runs three things at once — a pump copying upstream to
the browser, a driver injecting periodic `FramebufferUpdateRequest` frames,
and the client-input filter — and every one of the following is load-bearing
and invisible in a naive port. TypeScript has no threads, so an async port
has to reproduce them deliberately rather than inherit them.

1. **The driver waits for the client's first update request.** The client's
   `SetPixelFormat` and `SetEncodings` precede it; a driver that injected
   earlier would have the server answer in its *own* pixel format and the
   client render those frames with swapped colours. `rfb-filter.ts` already
   exposes the signal (`onClientReady`).
2. **Every write to upstream is guarded by one lock**, so the driver cannot
   interleave halfway through a message the filter is forwarding. The ported
   filter already writes each message in a single call, which is the half of
   this that carries over; the lock is the other half.
3. **Teardown stops the driver first**, then unblocks the pump, then joins —
   so the driver cannot write to a stream already being torn down.
4. **Pump errors that are `OSError` or `ValueError` are shutdown races and are
   logged, not raised.** The filter's result is authoritative. A port that
   propagated them would turn every ordinary disconnect into an error.

## Known cross-port misalignments

### A malformed prompt rule behaves differently in all three ports

`{"regex": 123}` — a rules file with a non-string regex:

- **Python** raises `TypeError` out of `re.compile`, which `compile_patterns`
  does not catch, so the detector fails to construct *even in lenient mode* —
  the one mode whose purpose is to survive a broken rule.
- **Go** coerces it through `asString` to `""`, which compiles to a pattern
  matching every screen. One typo becomes a rule that always fires.
- **TypeScript** records it as a compile failure and skips the rule, which is
  the only reading that does what lenient mode says it does.

Relatedly, a non-string `input_type` is refused by Python's Pydantic model
with a `ValidationError` mid-detection; the TypeScript port falls back to the
documented default rather than ending a session over a cosmetic field. And a
`negative_regex` of `null` becomes the string `"None"` in Python, `""` in Go
(no exclusion), `"null"` in TypeScript.

All are recorded in `detector_golden.json`. Fixing them means agreeing on one
behaviour — most likely "record a compile failure and skip" — across all four
ports at once.

### Identity-frame version accepts a boolean in Python only

`parse_identity_frame` tests `version in frozenset({1})`. Python's `True == 1`,
so a frame carrying `"version": true` is read as version 1 and accepted. Go's
`identityVersion` (`deckmux/identity.go`) accepts it too; the TypeScript port
refuses a bool. Recorded in `deckmux_identity_golden.json` as
`python_boolean_version` so the divergence stays visible. Fixing it means
tightening the Python check, which is a behaviour change in the reference and
should land across all four ports together.

Found while porting. Neither is a missing feature; both are worth settling.

**Webhook signature ambiguity.** The signed material is
`timestamp + "." + body`, so a body beginning with digits and a dot can be
re-read as part of the timestamp: a signature over `0.body` at `17000000` is
byte-identical to one over `body` at `17000000.0`, and since both timestamps
name the same instant the second *verifies*. Confirmed against the Python
reference, and shared by Go and C#. Not reachable for the JSON bodies the
governance webhook actually sends (they begin with `{`), but the scheme is
ambiguous in principle; the fix — length-prefixing or hex-encoding the
timestamp — has to land in all four ports together. The TypeScript port
matches the current behaviour and pins it with a test that says why.

**SSH placement.** Go and C# put the SSH client in `transports/` and the SSH
server in `gateway/`. Python inverts both: the asyncssh *server* is in
`provide-uterm-client/.../transports/ssh.py` and the asyncssh *client* is in
`provide-uterm-server/.../connectors/ssh.py`. Every port has both sides, so
this is placement only — but it puts a server in a client package and a client
in a server package, and it makes cross-port comparison read as a gap (the Go
`transports/ssh.go` header comment records it as one, scoped to that package).
This port follows the Go/C# layout. Re-homing the Python side is a separate
change.

**Chaos jitter.** Deliberately language-specific: each port draws the delay
from its own seeded generator, as the Go port already did. What is aligned,
and corpus-pinned, is the fault *schedule* — which read drops, which returns
empty, and the injected message.

## Cross-language obligations

Landing the port is not only new files. These existing artefacts have to
learn about a fourth implementation:

| Artefact | Change needed | Status |
|---|---|---|
| `spec/behavior_vectors.json` | `policy_cases` consumed directly by the TS suite | **done** |
| `spec/behavior.json` | add a `typescript` entry to `hello_defaults` | todo — waits on the TS server, which has to *have* the capabilities before it can claim them |
| `docs/security-language-parity.md` | add a TypeScript column | **partial** — the fan-out and session-lifecycle tables carry one; the top security-controls table does not, because every cell would read `unserved` |
| `docs/protocol-matrix.md` | add a TypeScript column | **partial** — the fan-out table carries one and there is a TypeScript runtime-status section; the hijack/resume/tunnel/health tables stay two-column until the Node server serves those surfaces |
| `conformance/live` | run the live scenarios against the TS server | **partial** — TypeScript is registered in both roles and its client drives complete backends. Its server announces no named hijack capability, so capability-gated hijack scenarios are skipped rather than evidence of full backend parity; complete server cells wait on the WebSocket and lifecycle prerequisites above |
| `scripts/check_max_loc.py` | 777-line cap covers `.ts` | **done** |
| `ci/quality_checks.sh` | golden-corpus drift gate | **done** |
| `.github/workflows/ci.yml` | typecheck, emit build, lint and coverage in `npm-quality` | **done** |

## Telemetry: fixed upstream, waiting on a release

The port must log through `provide.telemetry`, never through OpenTelemetry
directly — the same rule the Python reference and the Go port follow. The
TypeScript sibling is the right dependency: `@provide-io/telemetry`, which
exports `getLogger` / `Logger` (the analogue of Go's `ptel.GetLogger`) and
keeps OpenTelemetry as an optional peer dependency with a browser no-op.

`@provide-io/telemetry@0.5.2` — still what npm serves — cannot be imported
from Node at all. It declares `"type": "module"` but its `dist/` contains 115
extensionless relative imports (`from './config'`), which Node's ESM resolver
rejects:

```
$ node --input-type=module -e "import('@provide-io/telemetry')"
ERR_MODULE_NOT_FOUND: Cannot find module '.../dist/config'
    imported from .../dist/index.js
```

Root cause was in `provide-telemetry/typescript/tsconfig.json`: it built with
`"moduleResolution": "bundler"` and emitted with plain `tsc`. Bundler
resolution allows extensionless specifiers in source, `tsc` does not rewrite
them on emit, and the result loads only under a bundler.

**Fixed upstream** in `provide-telemetry` (`292d306c`, not yet published):
`nodenext` resolution with explicit `.js` specifiers across source, tests and
scripts. Nothing already in that repo's pipeline could have caught this —
lint, typecheck and its 1666-test vitest suite all resolve like a bundler and
were green the whole time it was broken — so the fix also adds
`ci/verify-npm-consumer-package.sh`, which packs the tarball and imports every
entry point from a real Node process. It was verified to exit 1 against a
`dist/` with the extensions stripped back off.

**Remaining step: publish.** This port picks the dependency up when a release
carrying that fix reaches npm.

**What is unblocked meanwhile.** The layering the Go port uses — library
packages take an injectable logger, only transports and above call
`ptel.GetLogger` — does not need the concrete implementation. `src/telemetry/`
declares the `Logger` interface structurally, matching the one
`@provide-io/telemetry` exports, plus a `noopLogger` default. Library modules
depend on that and stay decoupled and testable today.

`src/telemetry/get-logger.ts` is a **deliberate stand-in** for the concrete
`getLogger`, so the layers above the libraries are not held up. It emits the
same structured record shape (name, level, field object, optional message)
behind the same `Logger` interface, which makes it a re-export away from the
real thing: when the release lands, that module collapses to an export line
and no caller changes.

What it deliberately does **not** do, because faking it would be worse than
its absence: trace and span correlation, sampling, PII redaction, and OTLP
export. Those are precisely why the real package is the target rather than
this being treated as sufficient. Deleting it is the definition of done for
this section.

When the release lands, `src/telemetry/` re-exports the real `getLogger` and
swaps its interface for the imported one — a type-level no-op for every
caller — and becomes the only place the package name appears, with a CI check
forbidding direct `@opentelemetry/*` imports.

## Recorded divergences

Deliberate, tested differences from the CPython reference. Each is asserted
in a test so it cannot drift silently.

| Area | Divergence | Rationale |
|---|---|---|
| `redaction` | `\d` and `\w` are ASCII-only, not Unicode-aware | Host engine semantics; Go's RE2 has the same boundary |
| `redaction` | A leading `(?i)`/`(?m)`/`(?s)` is translated into RegExp flags | ECMAScript has no inline-flag syntax, so the alternative is a hard compile error |
| `control-channel` | JSON renders `0.0` as `0` | Go and C# do the same; the canonical-JSON signature path will not |
| `colors` | `rewriteParams` passes a non-digit SGR component through where CPython raises | Unreachable from the SGR scanner; passing through is the safer of the two |
| `emulator` | `resize` clips at the top deterministically, where the reference varies by whether the screen was read first | The reference buffer materialises rows on read, so a shrink behaves differently; deterministic clipping is what it documents |
| `vt` | An unhandled C0 control is drawn, where pyte stalls its parser and swallows the rest of the stream | Matches the Go port; a stray byte freezing the display permanently is a bug, not a contract |
| `pycompat` | An integral number renders as a Python `int`; insertion order is not preserved for integer-like object keys | JavaScript has one number type and reorders such keys — neither affects the canonical signing path |
| `ansi` | Token digit classes are ASCII-only, so a Unicode-digit token is left verbatim | Same `\d` boundary as `redaction`; the patterns spell `[0-9]` to make the intent explicit |
| `cloudflare` | a request body that is not valid JSON returns nothing, where the reference raises | `request_json` returns an empty object for every other bad input — wrong content type, oversized, empty, not an object — but lets a `JSONDecodeError` escape. Whether that surfaces as a 500 depends on a handler above it this port has not traced; the inconsistency within the function is certain. **Worth checking upstream** |
| `gateway` | a subnegotiation whose terminating `IAC SE` is split across two reads still completes, where the reference loses it | Inside a subnegotiation the reference appends a dangling `IAC` to the payload as a literal instead of holding it, so the sequence never ends: the terminal type is never learnt and the handshake never completes. A two-byte terminator landing on a segment boundary is ordinary, so this is reachable from a real client. **Worth fixing in the reference** |
| `gateway` | an option nobody asked about gets silence rather than a refusal | Carried over. RFC 854 asks for `DONT`/`WONT`, and a client that waits for one waits forever; whether any client in practice does is not something this port can answer, so it does what the reference does |
| `tunnelclient` | a request stops being counted as pending the moment it is decided, where the reference counts it until the coroutine awaiting it resumes | A window this runtime has no equivalent of. The count answers "how many are still undecided", which is what it is read as |
| `transports` | a missing file, a denied permission and an interrupted call are not retried, where the reference retries all three | All three are `OSError` in Python, so the reference spends the whole budget on them. None is a transport that might come back: the next attempt fails identically, and retrying only delays the report |
| `transports` | after giving up, `session` names nothing, where the reference keeps pointing at the session it just closed | A later call there fails against the dead session and rebuilds; this one connects afresh. Same end state, and no handle to a closed socket in between |
| `tunnel` | an invite whose stored expiry is `NaN` or infinite is refused, where the reference takes it | `now > nan` is false in both languages, so such an invite never expires there. Neither value can arrive through JSON, and refusing is the safe direction |
| `tunnel` | an invite whose stored token is `null` is refused, where the reference hands back the token `"None"` | `str(None)`. It authenticates nobody — it cannot verify against the tunnel's hash — but answering "here is your token" for a store written wrong is worse than refusing |
| `mcp` | which of two equally-ranked roles `primaryRole` names is the port's own answer, not a matched one | The reference holds roles in a `frozenset`, so its `max` over two unrecognised roles — which rank alike — depends on hash order. The port keeps the first given. Display only: no decision consults it |
| `mcp` | a snapshot that is not a mapping is passed through, where the reference raises | `_clean_snapshot` reads `.get` off whatever the server put under `snapshot`, so a bare string raises inside the tool and the caller sees a tool error instead of the answer. Only a mapping is cleaned here and anything else is left as it arrived: a malformed answer says more than a stack trace, and nothing downstream reads it as a screen |
| `mcp` | what counts as a *valid* regex is the host engine's, so `(a)\2` — an invalid group reference to the reference — compiles here as a legacy escape | The two engines never agreed on validity or on how a refusal reads, and neither bounds matching time. What both ports do share is enforced exactly: the length cap, the structural denylist, and the refusal contract around whatever the engine says. The pattern matches a control character rather than a group, and a filter that matches nothing shows nothing |
| `mcp` | `100.64.0.1` (RFC 6598 carrier-grade NAT) is **not** treated as internal | Neither runtime classifies it as private, so an LLM may point a session into a CGNAT range. Faithful to the reference and recorded here because it is the kind of gap that reads as an oversight rather than a decision |
| `graphical` | an endpoint whose bracket is never closed is refused with a code, where the reference raises | `parse_rfb_endpoint` guards only its port lookup, so `urlparse` raises a bare `ValueError` on `[2001:db8::1:5900` and an operator's typo becomes a 500 where it earned a 400. Same in `parse_litevirt_endpoint`. **Worth fixing in the reference** |
| `graphical` | a target seeded into a *closed* registry is still accepted, as in the reference | `add_static` is the one operation that consults neither the scope nor the closed flag. Carried over: seeding is what a deployment does to itself at startup rather than something a caller asks for, so the port records the asymmetry instead of tightening it |
| `pty` | a PAM notify line that is valid JSON but not an *object* returns nothing, where the reference raises | `_parse_event` documents itself as returning `None` on any error, but calls `.get` on a list, a string or a null and raises `AttributeError`. The exception leaves the connection handler, so one such line from any sender past the socket's 0600/peer-uid gate ends that connection and logs a traceback. The port does what the docstring says. **Worth fixing in the reference** |
| `serverconfig` | `created_at` on a session definition is checked for shape, not parsed | The reference uses Pydantic's own date-time grammar; reproducing its error taxonomy is a unit of its own, so the port checks the field is a string, a number or a TOML time and leaves the instant to whoever reads it |
| `serverconfig` | a name nobody defined in a `[[sessions]]` entry becomes a connector setting rather than a startup failure | The reference's own before-validator folds unrecognised keys into `connector_config`, which defeats `extra="forbid"` for that one section: a mistyped `recording_enabled` configures nothing and recording stays off. Carried over rather than corrected — a connector's options are open-ended and have to reach it somehow |
| `server` | a 405 names only the verbs this port binds, where the reference names the whole session family | The reference binds all nineteen session capabilities, so `PUT /api/sessions/{id}` answers `Allow: DELETE, GET, PATCH`; this port binds the read half and answers `Allow: GET`. Advertising operations it cannot serve would send a client to a verb that 404s, so the header shrinks with the binding. Recorded as an assertion in `server/app.test.ts` against the reference's own recorded header |
| `server` | an invalid `?limit=` or `?q=`, or a malformed `worker_id`/`hijack_id` in a lease path, is a 422 carrying one `detail` string, where the reference carries its framework's validation envelope | Same status, different body: reproducing FastAPI's per-field error list (`type`, `loc`, `msg`, `input`, `ctx`) is a unit of its own and no scenario reads it. The refusal itself is exact — the same bounds, refused rather than clamped |
| `server` | `/api/security-posture` is not served | The reference's one authenticated endpoint outside the shared contract. Its body would diverge anyway until the declared auth mode is carried past `setup_dev_idp`'s rewrite, which the reference does with a private attribute |
| `serverauth` | the one refusal whose text is CPython's codec message is worded differently | `Invalid header string: 'utf-8' codec can't decode byte 0x9e in position 0: invalid start byte` — PyJWT hands `json.loads` raw bytes, so the message is CPython's UTF-8 error taxonomy. The refusal *kind* (`DecodeError`) matches, which is what anything downstream reads; the text is logged and never served. Asserted as a divergence rather than left as a comment |
| `serverauth` | an asymmetric algorithm is refused even against a real PEM key | Only HS256 is implemented. Against a shared secret — what a `dev_token` deployment has — the reference refuses identically (`InvalidKeyError`, "Could not parse the provided public key."), and this matches it. Against a genuine RS256 deployment the reference would verify and this port fails closed |
| `serverconfig` | `security.mode` is compared verbatim for headers and normalised for the posture report | The reference's own inconsistency, carried over: a config writing `STRICT` reports as strict and serves the relaxed headers |
| `cloudflare/sse` | An event field holding a whole-valued float renders as `1700000000`, not `1700000000.0` | The `pycompat` number divergence reaching a wire format: both ends read the field as JSON, so the value survives — only the bytes differ |
| `cloudflare/sse` | An `after_seq` beyond 2^53−1 is rounded to the nearest double | Both then ask for events after a sequence larger than any that exists, so the answer is the same; the number asked for is not |
| `cloudflare/ws-send` | A `null` in a terminal frame's data stringifies to `"null"`, not `"None"` | The same `str(None)` difference; unreachable from the session, which never builds a terminal frame without data |
| `cloudflare/jwt` | A `null` inside a roles claim stringifies to `"null"`, not `"None"` | `str(None)` against `String(null)`; inert either way, since neither is a role this system knows and the principal resolves identically |
