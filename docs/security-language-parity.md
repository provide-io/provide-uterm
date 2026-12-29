# Security controls by deployment

[Documentation](README.md) / [Compare servers](protocol-matrix.md) / [Worker differences](cloudflare-divergence-matrix.md)

The hosted column covers Python (FastAPI), Go, C#, Rust and TypeScript
(Node.js). The Workers column covers both the Python and TypeScript
Cloudflare Workers unless a row distinguishes them.

## Identity and access

| Control | Hosted servers | Workers |
|---|---|---|
| Sign-in | App JWT, development token, API key, trusted header or identity webhook | JWT only |
| Cloudflare Access | All five can verify Access JWTs. FastAPI accepts fewer token sources. | Verified Access JWT |
| Roles | Viewer, operator, admin | Same |
| Identity and authorization webhooks | Separate providers, signed responses when configured | Durable Object policy |
| Fan-out | Per-session authorization on every send | Unavailable |
| Human VNC relay | WebSocket with RFB input filtering and principal-bound injection | Unavailable |
| Pending hijack | Blocks WebSocket acquisition | See [lease behavior](protocol/sessions.md#hijack-control) |
| CDN integrity | Configurable xterm integrity on CDN tags | Worker SPA shell |

An unsigned Access email header never establishes identity. For verified
JWTs, see [token sources and configuration](#how-to-enable-optional-surfaces).
For Worker browser requests, see [cookie and origin checks](cloudflare-security.md).

The Node server combines [JWT verification](../packages/provide-uterm-ts/src/server/identity.ts)
with [role and scope checks](../packages/provide-uterm-ts/src/server/authorization.ts).
Its [bootstrap](../packages/provide-uterm-ts/src/server/bootstrap.ts) restricts
`dev_token` to loopback and refuses unsupported protections at startup.
See [TypeScript settings](../packages/provide-uterm-ts/README.md#settings).

## Fan-out authorization and governance

Cloudflare has no fan-out surface (`N/A`).

The five group operations — create, list, delete, send, and grant — are
global-admin-only. Session-scoped admins and all other authenticated
principals are rejected before request parsing or group lookup. Group access
never substitutes for current authorization to each target session.

By default a group can contain only known sessions. To allow dormant IDs
when creating a group, set `fanout_allow_unknown_members` to `true`. A group
grant never bypasses session authorization. Both REST and browser requests
fail closed on policy errors.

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
adapters by the [fan-out scenario runner](../scripts/run_fanout_security_scenarios.py).

## Session lifecycle security

The executable lifecycle contract distinguishes a `served` route from an
authenticated explicit refusal (`unsupported`) and from a surface that is not
mounted at all (`unserved`). `unsupported (501)` below means the adapter must
observe the documented refusal through a public authenticated HTTP route; it
is not a synthetic skipped result. Label definitions:
[`docs/parity-labels.md`](./parity-labels.md).

| Scenario | Hosted servers | Python Worker | TypeScript Worker |
|---|---|---|---|
| Fragmented browser and worker messages | served | served | served |
| Fragmented tunnel messages | served | unserved | served |
| Browser quota rejection, rollback and recovery | served | unsupported (501) | unsupported (501) |
| Signed governance allow, deny and unavailable cases | served | unsupported (501) | unsupported (501) |
| Resume current owner and reject replay | served | served | served |
| Reject a stale owner or non-owner step | served | served | served |
| Refuse expired approvals | served | unserved | unserved |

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
[Tunnel endpoints](./protocol/tunnels.md#tunnel-endpoints) for the endpoint
side and [Worker tunnel transport](protocol/worker-cases.md#11-tunnel-transport)
for the pinned divergence.

## JSON from outside

How deep the lists and objects of a JSON text nest is counted in the text, before
it is parsed. A control frame may have 32 levels, any other JSON 64: the header
and the claims of a token, the body of a request, the answers of webhooks and key
sets, tunnel frames, capture files, recordings. One level more is answered as
malformed JSON is at the same place. The corpus is `jsonnesting`.

## Intentional de-scopes (not bugs)

1. **CF Access email header** — The JWT resolvers ignore `Cf-Access-Authenticated-User-Email`. Only a verified token can establish the Access subject.

2. **Self-hosted SPA without CDN** — When the frontend is baked under `/assets` or `index.html`, Subresource Integrity for third-party CDNs is N/A. Configure CDN + integrity only when loading remote xterm.

## How to enable optional surfaces

### CF Access verified JWT

See the [Access example](../scripts/uterm-server.cf-access.example.toml).
Python [fills empty issuer and JWKS settings](../packages/provide-uterm-server/src/provide/uterm/server/config_schema.py)
from the team domain. Its [local JWT resolver](../packages/provide-uterm-server/src/provide/uterm/server/auth.py)
checks a bearer token first and then the configured `token_cookie`.
Go, C#, Rust and Node use the first available token in this order.

1. `Authorization: Bearer`
2. `CF-Access-JWT-Assertion`
3. `CF_Authorization` cookie
4. Configured application cookie (`uterm_token` by default)

```toml
[auth]
mode = "jwt"
cf_access_team_domain = "myteam"
jwt_issuer = ""   # empty so team-domain auto-fill applies (default "provide-uterm" would block fill)
jwt_audience = "<your-access-app-aud>"
jwt_algorithms = ["RS256"]
jwt_default_role = "viewer"
```

C# validates RS256 via JWKS (`JwtJwksUrl` / team-domain auto-fill) or RSA public PEM; HS256 remains for `dev_token` only. The key set is fetched through the egress guard, believed for 300 s, and fetched again for an unknown key id at most every 30 s.

### Authz webhook (all five hosted servers)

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

All five hosted servers support GUI attach and the browser relay over raw
RFB TCP or LiteVirt `ProxyVNC`. Python requires the
`provide-uterm-platform[litevirt]` extra for gRPC and returns 501 when
that dependency is missing. LiteVirt verifies TLS by default. Reserve
`insecure_no_tls` for loopback targets.

- Python uses `filter_rfb_client_input` and `run_human_relay_streams`.
- [C#](../packages/provide-uterm-csharp/src/Provide.Uterm/Server/UtermServer.HumanVnc.cs) uses `RfbInputFilter` and `HumanRelay`.
- [Go](../packages/provide-uterm-go/server/bridge_rest_gui_vnc.go) uses `vnc.ServeHumanRelay`.
- [Rust](../packages/provide-uterm-rust/src/server/routes_platform/vnc.rs) and [TypeScript](../packages/provide-uterm-ts/src/server/vnc-socket.ts) serve the same socket path.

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
  [fan-out scenario runner](../scripts/run_fanout_security_scenarios.py)
