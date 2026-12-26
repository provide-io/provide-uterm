# Security surface parity — Python / Go / C# / Rust / Cloudflare / TypeScript

Last updated: 2026-12-25.

This matrix is the **authoritative product-scope statement** for security
controls that are not automatically identical across languages. Wire
goldens and `spec/behavior.json` cover framing/policy strings; this doc
covers **identity, authorization webhooks, SPA asset integrity, graphical
human-relay, and fan-out authorization/governance**.

**Label vocabulary** — `served`, `unserved`, `unsupported`, `partial`, `N/A`
and the `Y`/`N` qualifiers are defined once in
[`docs/parity-labels.md`](./parity-labels.md). The served server backends are
Python (FastAPI), Go, C#, Rust, and Cloudflare; the TypeScript server is
`partial` (no PAM, no state kept across a restart), and is named
below where it serves a control.

| Surface | Python FastAPI | Cloudflare Worker | Go | C# | Rust | Notes |
|---|:---:|:---:|:---:|:---:|:---:|---|
| App JWT / dev_token / API key | Y | JWT only | Y | Y | Y | Shared model |
| **CF Access email header as identity** | N (not used on FastAPI) | **Y, JWT-only** (unsigned email header **rejected**) | **N by design** | **N by design** | **N by design** | Never trust spoofable Access email headers |
| **CF Access verified JWT sources** | N/A (app JWT) | Y (Worker Access JWT) | **Y** (`CF-Access-JWT-Assertion` + `CF_Authorization` cookie + Bearer + app cookie) | **Y** (same order) | **Y** (same order as Go) | `cf_access_team_domain` auto-fills JWKS/issuer when empty; `jwt_default_role` for Access JWTs without roles claim |
| Local RBAC authz | Y | Y | Y | Y | Y | viewer/operator/admin |
| **Authz decision webhook** (signed response when secret set) | Y | N/A (DO policy different) | **Y** (`WebhookAuthorizationProvider`) | **Y** (`WebhookAuthorizationProvider`) | **Y** (`WebhookAuthorizationProvider`) | Wired via `governance.authz_webhook_url` |
| IdP webhook + signed response | Y | N/A | Y | Y | Y | Distinct from authz webhook |
| SPA CDN xterm **SRI** | Y (UI config) | Y (Worker SPA shell) | Y (`UI.XtermCDNIntegrity`) | Y (`ui.xterm_cdn_integrity`) | Y (`ui.xterm_cdn_integrity`) | Self-hosted `index.html` is same-origin; SRI applies to CDN tags only |
| Human VNC relay (WS + RFB input filter) | **Y** (filter + WS route) | N | **Y** (`ServeHumanRelay` + mounted `/gui/vnc`) | **Y** (`HumanRelay` + `/gui/vnc`, RFB TCP) | **Y** (`/gui/vnc`, litevirt or RFB TCP) | Path: `WS /worker/{id}/hijack/{hid}/gui/vnc`; inject fail-closed |
| GUI inject principal-bound (`acquired_by`) | Y | N/A | Y | Y | Y | Cross-language |
| Hijack `pending` blocks WS acquire | Y | N/A (REST hijack) | Y | Y | Y | Cross-language |

TypeScript has no column in this table. Its server authenticates in every mode, with key sets, Cloudflare Access tokens
(read as Go does), API keys and the signed identity webhook, applies the local role
rules or the authorization webhook on every route and WebSocket, lets a pending
hijack block the next one, relays a console to a browser through the input
filter under a lease bound to its principal, and pins the xterm files of a CDN
with `ui.xterm_cdn_integrity`. A setting for a protection it does
not implement stops it at startup, rather than being ignored; the
[package README](../packages/provide-uterm-ts/README.md#settings) lists them.

## Fan-out authorization and governance

Cloudflare has no fan-out surface (`N/A`).

The five group operations — create, list, delete, send, and grant — are
global-admin-only. Session-scoped admins and all other authenticated
principals are rejected before request parsing or group lookup. Group access
never substitutes for current authorization to each target session.

Label definitions: [`docs/parity-labels.md`](./parity-labels.md).

| Control | Python FastAPI | Go | C# | Rust | TypeScript |
|---|:---:|:---:|:---:|:---:|:---:|
| REST routes served by a running server | Y | Y | Y | Y | Y |
| Global admin required for create/list/delete/send/grant | Y | Y | Y | Y | Y |
| Browser-WS fan-out send served | Y | Y | Y | Y | Y |
| Unknown members rejected by default | Y | Y | Y | Y | Y |
| Dormant-member opt-in | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` | `fanout_allow_unknown_members` |
| Current session authz checked on every send | Y | Y | Y | Y | Y |
| Current session authz checked on approval release | Y | Y | Y | Y | Y |
| Group grantee without session access receives input | N | N | N | N | N |
| Configured policy may be silently bypassed | N | N | N | N | N |
| Policy deny / hold / release surface | served | served | served | served | served |
| Policy transport/error failure | fail closed | fail closed | fail closed | fail closed | fail closed |

Go, C#, Rust, and TypeScript ask the webhook of `governance.policy_webhook_url` as
Python does, for REST and browser-WS sends alike (Go: `server/policy_webhook.go`; C#:
`Fanout/Controller.Policy.cs`, `FanoutPolicyTests.cs`; Rust:
`src/serverauth/webhook_policy.rs`, `tests/server_policy_webhook.rs`; TypeScript:
`src/server/fanout-policy.ts`, `src/server/fanout.test.ts`). An
approved command is judged once more when it is released, and refused if the
policy denies it by then. Keys sent with REST `hijack send` are judged like a
browser's.

In the TypeScript server a denied command of REST `hijack send` is a 403 and a
held one a 202, and the answer must be signed when a secret is set
(`packages/provide-uterm-ts/src/server/rest-input.test.ts`,
`packages/provide-uterm-ts/src/server/session-lifecycle-scenarios.test.ts`). It serves the routes
that list and decide held commands
(`packages/provide-uterm-ts/src/server/approval-routes.test.ts`); as in Python,
nobody approves a command of their own.

The dormant-member option changes creation only. A dormant ID that later
registers is still resolved and authorized against the principal who performs
the send. Revocation after group creation has the same result: that member is
reported as failed and no input or `fanout_input` observer event is emitted.

Before launching a client, the live matrix intersects each scenario's
requirements with the selected client's registered static capabilities and the
running server's announced capabilities. It validates the capabilities in the
client result again after the run. All five servers announce
`fanout.rest.strict`.

Policy, authorization-mutation, capture, storage, and deadline behavior is
defined by `spec/fanout_security_scenarios.json` and executed across the native
adapters by `scripts/run_fanout_security_scenarios.py`.

## Session lifecycle security

The executable lifecycle contract distinguishes a `served` route from an
authenticated explicit refusal (`unsupported`) and from a surface that is not
mounted at all (`unserved`). `unsupported (501)` below means the adapter must
observe the documented refusal through a public authenticated HTTP route; it
is not a synthetic skipped result. Label definitions:
[`docs/parity-labels.md`](./parity-labels.md).

| Scenario | Python | Go | C# | Rust | Cloudflare (Python) | Cloudflare (TypeScript) | TypeScript |
|---|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| Fragmented browser WebSocket message | served | served | served | served | served | served | served |
| Fragmented worker WebSocket message | served | served | served | served | served | served | served |
| Fragmented tunnel WebSocket message | served | served | served | served | unserved | served | served |
| Browser quota rejection, rollback, recovery | served | served | served | served | unsupported (501) | unsupported (501) | served |
| Signed governance allow | served | served | served | served | unsupported (501) | unsupported (501) | served |
| Signed governance deny | served | served | served | served | unsupported (501) | unsupported (501) | served |
| Signed governance unavailable, fail closed | served | served | served | served | unsupported (501) | unsupported (501) | served |
| Resume current owner and reject replay | served | served | served | served | served | served | served |
| Reject stale owner after competing acquisition | served | served | served | served | served | served | served |
| Reject non-owner browser step | served | served | served | served | served | served | served |
| Refuse an approval whose time is up | served | served | served | served | unserved | unserved | served |

The source of truth is `spec/session_lifecycle_security_scenarios.json`, executed
by `scripts/run_session_lifecycle_security_scenarios.py`. Served cells must emit
normalized observations from native handlers. TypeScript's adapter,
`src/server/session-lifecycle-scenarios.test.ts`, also checks that no route of
an `unserved` cell answers. Cloudflare does not silently simulate per-principal quotas or
signed governance.

The adapter of the TypeScript Worker, `cloudflare_typescript`, is
`src/testing/workerd/lifecycle.scenario.ts`, in a workerd of the machine that
runs it.

Rust's adapter is `tests/session_lifecycle_security_scenarios.rs`, against a
running server. An oversized message ends the connection there, as in Go, where
Python drops the message and keeps it; the contract asks only that it is
refused.

The Python Worker's tunnel cell is about the multiplexed *transport*, not about
the endpoint. That Worker does mount a tunnel agent WebSocket: `entry/registry.py`
matches `/tunnel/{id}` and proxies it to the Durable Object, which upgrades it
with the ordinary worker socket role (`do/session_runtime/fetch.py`). What is
absent is the mux itself. No `is_tunnel_worker` state exists at the edge, so the
browser-to-agent direction is never re-encoded into the binary channel framing,
and on the inbound side `api/tunnel_routes.py` handles the control (`0x00`) and
HTTP-inspect (`0x03`) channels but folds every remaining channel into the
terminal channel, so TCP (`0x02`) is not demultiplexed. The transport the
fragmentation scenario drives is therefore `unserved` there even though the
agent endpoint is served — see
[`protocol-matrix.md`](./protocol-matrix.md#tunnel-endpoints) for the endpoint
side and row 11 of
[`cloudflare-divergence-matrix.md`](./cloudflare-divergence-matrix.md) for the
pinned divergence.

## JSON from outside

How deep the lists and objects of a JSON text nest is counted in the text, before
it is parsed. A control frame may have 32 levels, any other JSON 64: the header
and the claims of a token, the body of a request, the answers of webhooks and key
sets, tunnel frames, capture files, recordings. One level more is answered as
malformed JSON is at the same place. The corpus is `jsonnesting`.

## Intentional de-scopes (not bugs)

1. **CF Access email header on Go/C#/Rust** — Do **not** trust `Cf-Access-Authenticated-User-Email`. That header is client-forgeable without Access in front. Correct pattern: accept only cryptographically verified JWT material (`Authorization: Bearer`, `CF-Access-JWT-Assertion`, or `CF_Authorization` cookie). Regression: spoofed Access email must not change `subject_id`.

2. **Self-hosted SPA without CDN** — When the frontend is baked under `/assets` or `index.html`, Subresource Integrity for third-party CDNs is N/A. Configure CDN + integrity only when loading remote xterm.

3. **Litevirt gRPC on Python/C#** — Go dials litevirt `ProxyVNC` for human relay; Rust and TypeScript relay both litevirt and RFB targets; C# dials RFB TCP targets; Python ships the stream relay + authz-gated WS route (backend dial may 501 for litevirt until a gRPC client is added).

## How to enable optional surfaces

### CF Access verified JWT (Go / C# / Rust)

Full worked example: `scripts/uterm-server.cf-access.example.toml`.

```toml
[auth]
mode = "jwt"
cf_access_team_domain = "myteam"
jwt_issuer = ""   # empty so team-domain auto-fill applies (default "provide-uterm" would block fill)
jwt_audience = "<your-access-app-aud>"
jwt_algorithms = ["RS256"]
jwt_default_role = "viewer"
```

Token source order (first wins): Bearer → `CF-Access-JWT-Assertion` → `CF_Authorization` cookie → `uterm_token` cookie.

C# validates RS256 via JWKS (`JwtJwksUrl` / team-domain auto-fill) or RSA public PEM; HS256 remains for `dev_token` only. The key set is fetched through the egress guard, believed for 300 s, and fetched again for an unknown key id at most every 30 s.

### Authz webhook (Python / Go / C# / Rust)

```toml
[governance]
authz_webhook_url = "https://policy.example.com/authz"
authz_webhook_secret = "…"   # enables require_signed_response
authz_webhook_timeout_s = 2.0
```

Responses must include `X-Uterm-Timestamp` + `X-Uterm-Signature` over the body when a secret is set (same scheme as IdP webhooks). The same holds for the policy, fan-out, behavioral and output governance webhooks: an answer that is not signed is a denial.

### C# SPA CDN SRI

```toml
[ui]
xterm_cdn = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0"
xterm_cdn_integrity = "sha384-…"
fitaddon_cdn = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0"
fitaddon_cdn_integrity = "sha384-…"
```

Every page links these. The URLs are the defaults; the hashes have none, and without one the tag carries no `integrity`.

### Human VNC relay

```text
WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc?target_id=<graphical_target>
```

- **Python**: `filter_rfb_client_input` / `run_human_relay_streams`; FastAPI WS route (authz + lease ownership; optional `vnc_upstream_factory`)
- **C#**: `RfbInputFilter` + `HumanRelay`; ASP.NET WS route (RFB TCP dial)
- **Go**: `vnc.ServeHumanRelay` (litevirt ProxyVNC) mounted on the same path
- **Rust**: `src/server/routes_platform/vnc.rs` on the same path (litevirt `ProxyVNC` or RFB TCP dial)
- **TypeScript**: `src/server/vnc-socket.ts` on the same path (litevirt `ProxyVNC` or RFB TCP dial)

Null / missing inject callback drops KeyEvent, PointerEvent, and ClientCutText (fail closed). Non-input client messages always pass through after the None-security handshake. Inject requires operator/admin + owned hijack lease.

The socket opens for an operator or admin with an owned, live hijack lease who also has the capability `graphical.session.attach` and may drive the session (`session.control.hijack`), by who they are or by a control link; an unknown session is refused. The lease alone is not enough, for it outlives the right it was taken by. Whoever is refused gets close code 1008 and nothing is dialled. The corpus is `vncdoor`.

One difference: C# drops the keys, clicks and pastes under a lease that names nobody as its holder, and shows the screen. Python lets them through. The routes of a server always name a holder, so only a program that takes its leases from the hub itself can meet it.

## Verification

Security regressions for these surfaces live in:

- Python: `test_gui_principal_bind.py`, `test_vnc_rfb_filter.py`, `test_vnc_human_relay.py`, `test_ws_gui_vnc.py`, CF auth/webhook/SPA tests, lease pending
- Go: `serverauth` CF Access JWT + `webhook_authz_test.go`, GUI attach/ops/vnc route, lease pending, vnc filter, UI SRI
- C#: `CfAccessJwtTests`, `JwksJwtTests`, `WebhookAuthorizationTests`, `RfbInputFilterTests`, `HumanRelayTests`, GUI inject principal-bind, page SRI
- Rust: `src/serverauth/tests/` (identity, webhook authz and IdP, egress), `tests/security_identity.rs`, `tests/security_output.rs`, `tests/security_requests.rs` and `tests/ssh_credentials.rs` (the shared security corpora), `tests/server_platform_vnc.rs`, `tests/server_hijack_gui.rs`, `tests/server_pages.rs` (SRI), `tests/server_pages_fanout.rs`, `tests/fanout_approvals.rs`
- Fan-out: `conformance/live/scenarios/010_fanout_strict_admission.json`,
  `spec/fanout_security_scenarios.json`, and
  `scripts/run_fanout_security_scenarios.py`
