# Cloudflare Divergence Matrix

Where the **Cloudflare Worker** backend deliberately behaves differently from the
**FastAPI** backend, and the executable test that pins each difference.

This is a *divergence* table, not a capability table. Surfaces that behave
identically on both backends are out of scope — see
[`docs/protocol-matrix.md`](protocol-matrix.md) for the full capability contract
and [`spec/session_lifecycle_security_scenarios.json`](../spec/session_lifecycle_security_scenarios.json)
for the machine-readable per-backend scenario claims.

There are two implementations of the Worker, in Python
(`packages/provide-uterm-cloudflare`) and in TypeScript
(`packages/provide-uterm-ts/src/cloudflare`). The [matrix](#matrix) is about the
backend, whichever of them serves it. Where the TypeScript Worker differs from
the Python one is in [a table of its own](#the-typescript-worker).

Every row of the matrix is backed by a test in
`packages/provide-uterm-cloudflare/tests/`. Run them with:

```bash
uv run --frozen --package provide-uterm-cloudflare --extra dev \
  pytest -q packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py
```

## The root cause of most rows

A Cloudflare Worker is **always internet-facing** (there is no loopback bind, so
no "local dev is safe" escape hatch) and a Durable Object is **per-session and
evictable** (no process uptime, no cross-session registry, no long-lived
in-memory state). Nearly every row below follows from one of those two facts.

## Matrix

| # | Divergence | FastAPI behavior | Cloudflare behavior | Why (intentional reason) | Code evidence | Regression test |
|---|---|---|---|---|---|---|
| 1 | **Auth modes** | `jwt`, `dev_token` (loopback-gated stub IdP), `header` (proxy-trust, loopback or `trusted_proxy_ips`), `api_key`, `webhook` | `jwt` **only**; any other `AUTH_MODE` raises `ValueError` at config load, so the Worker fails to boot | Every non-`jwt` mode is safe only because it can be pinned to a loopback bind or a trusted proxy hop. The Worker has neither, so those modes would be an unauthenticated admin bypass on the public internet. | CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py:212-219`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py:143-197` | `test_edge_divergence_matrix.py::test_edge_rejects_every_auth_mode_except_jwt`<br>`::test_edge_accepts_jwt_auth_mode_case_insensitively`<br>`::test_edge_defaults_to_jwt_when_auth_mode_is_unset`<br>(also `test_security_hardening.py::test_config_rejects_dev_mode_in_all_environments`) |
| 2 | **Secret entropy floor** (worker bearer token) | 32-char + placeholder floor applied only on a *production-like* config (`require_jwt_in_production`, or a non-loopback bind) | Same floor applied **unconditionally** to `WORKER_BEARER_TOKEN`, in every `ENVIRONMENT` | The floor guards an edge auth boundary that is reachable from the internet the moment it is deployed. There is no `ENVIRONMENT` in which a weak Worker token is contained. | CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py:47-67`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py:96-99` | `test_edge_divergence_matrix.py::test_edge_bearer_token_floor_applies_in_every_environment`<br>`::test_edge_bearer_token_placeholder_rejected_in_every_environment`<br>(also `test_security_hardening.py::TestWorkerBearerTokenFloor`) |
| 3 | **`hello.hijack_control`** — *no divergence; documented here because `protocol-matrix.md` claims one* | `"ws"`; WS `hijack_request` / `hijack_release` / `hijack_step` served | `"ws"`; the same three WS frames served, with the same admin/owner fencing | The Worker reached WS-hijack parity; the "Hijack control" table in `docs/protocol-matrix.md` still advertises `hijack_control=rest` and a `use_rest_hijack_api` refusal. **That refusal code exists nowhere in the tree.** The row is kept (with tests) so nobody "fixes" the drift by regressing the Worker to match the stale doc. | CF hello emitters: `do/session_runtime/fetch.py:390`, `do/session_runtime/lifecycle.py:145`, `api/ws_routes.py:406`<br>CF WS handler: `api/ws_routes.py:158-159,193`<br>FastAPI: `server/bridge/routes/websockets_impl.py:339` | `test_edge_divergence_matrix.py::test_edge_hello_advertises_ws_hijack_control`<br>`::test_edge_never_emits_a_rest_hijack_refusal_code`<br>(WS hijack served end-to-end: `test_owned_input_fencing_hijack_tunnel.py::test_browser_hijack_control_is_public_and_owner_fenced`) |
| 4 | **`hello.mcp_supported` / `hello.vnc_supported`** | Both default to `true` | Both keys **absent** from every `hello` the Worker emits | The Worker hosts no MCP server and no RFB relay. Omitting the key (rather than sending `false`) keeps the edge hello minimal; clients must read "absent" as "unsupported", which is what the frontend already does. Note the "Hijack control" table in `docs/protocol-matrix.md` records these as `false` on Cloudflare — the values are never sent at all, so a client that reads them as present-and-false is reading a doc, not the wire. | CF: `do/session_runtime/fetch.py:383-402`, `do/session_runtime/lifecycle.py:137-156`, `api/ws_routes.py:396-417`<br>FastAPI: `server/bridge/frames.py:279-280` | `test_edge_divergence_matrix.py::test_edge_hello_omits_mcp_and_vnc_capability_flags` |
| 5 | **VNC / RFB browser relay** | `WS /worker/{id}/hijack/{hijack_id}/gui/vnc` — authz + RFB frame filter, optional upstream dial | No such route; the path 404s. No RFB implementation ships in the Worker at all | The relay proxies a long-lived binary stream to an operator-supplied upstream host. That is a Worker-outbound socket to an arbitrary address with no egress control — deliberately not offered at the edge. | CF: no route in `entry/registry.py:23-30`; DO dispatch falls through to 404 at `api/http_routes/_dispatch.py:129`<br>FastAPI: `server/bridge/routes/ws_gui_vnc.py:153` | `test_edge_divergence_matrix.py::test_edge_has_no_vnc_rfb_relay_route`<br>`::test_edge_ships_no_rfb_implementation` |
| 6 | **`/api/lifecycle/browser-quota`** | Per-principal browser quota is enforced inside the hub on WS connect, with setup rollback | Route returns **501** `{"error": "per_principal_browser_quota_unsupported", "supported": false}` | Quota is *per principal across sessions*. A Durable Object is per session and cannot see another session's connection count, so the edge cannot enforce it — and silently accepting would be a false security guarantee. | CF: `entry/handlers.py:172-177`<br>FastAPI: `server/bridge/hub/connection.py:387,416` | `test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/browser-quota-per_principal_browser_quota_unsupported]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract` |
| 7 | **`/api/lifecycle/governance`** | Configured signed governance (policy / authz / audit webhooks) gates input, failing closed when the policy service is unavailable | Route returns **501** `{"error": "unsupported_governance", "supported": false}` | Governance requires a signed, synchronous outbound webhook on the input path. That is not wired at the edge, and a fail-*open* stand-in would defeat the control's purpose. | CF: `entry/handlers.py:172-177`<br>FastAPI: `server/config_schema.py:438` (`GovernanceConfig`) | `test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/governance-unsupported_governance]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract` |
| 8 | **`/api/lifecycle/capabilities`** | No such route (the FastAPI backend supports both capabilities, so it has nothing to refuse) | Returns 200 with `browser_quota.supported: false` and `governance.supported: false`, each naming its `refusal_route` | Clients must be able to *discover* rows 6 and 7 before attempting them, rather than probing for a 501. The document is the edge's machine-readable half of this table. | CF: `entry/handlers.py:157-171` | `test_worker_route_defs.py::test_lifecycle_capabilities_publish_explicit_edge_refusals` |
| 9 | **`/api/health` payload** | `status`, `ok`, `ready`, `service`, `version`, `uptime_s`, `active_sessions`, `control_plane_backend`, `features`; 503 while starting | Worker entry: `{ok, service, environment}`. Durable Object: `{ok, service}`. Always 200 | A Worker isolate has no process start time (no `uptime_s`), no cross-session registry (no `active_sessions`), and no control-plane backend choice. There is also no "starting" state to report — the isolate either serves the request or does not exist. | CF: `entry/handlers.py:151-152`, `api/http_routes/_dispatch.py:92-93`<br>FastAPI: `server/routes/health.py:61-98` | `test_edge_divergence_matrix.py::test_edge_worker_health_payload_is_minimal`<br>`::test_edge_durable_object_health_payload_is_minimal`<br>(also `test_http_routes_coverage.py::test_health_endpoint`) |
| 10 | **Hibernation + resume-token recovery** | No equivalent. The hub process holds sessions in memory for its lifetime; `hello.resume_supported` reflects whether a `resume_store` was configured | Cloudflare may evict a Durable Object with WebSockets still open. On wake, `browser_sockets` / `worker_ws` / the hijack session are empty and are rebuilt by the new runtime's constructor from DO SQLite plus per-socket `serializeAttachment`. Resume is on unless `RESUME_ENABLED` is false | This is a runtime property of Durable Objects, not a design choice — but the *recovery contract* is. Losing a hijack lease or a socket's role to an eviction the client never observed would be a silent authorization change, so both are made durable. | CF: `do/session_runtime/lifecycle.py:163`, `do/session_runtime/io.py:270`, `state/store.py:238`<br>UX contract: [`docs/operations/cf-hibernate-resume-ux.md`](operations/cf-hibernate-resume-ux.md)<br>FastAPI: `server/bridge/routes/websockets_impl.py:345` | `test_hibernate_wake_contract.py::test_hibernate_wake_restores_lease_and_broadcasts_via_get_websockets`<br>`::test_hibernate_wake_rebuilds_browser_owner_and_worker_generation`<br>`::test_socket_role_not_identity_after_hibernate`<br>`test_session_after_hibernation.py` |
| 11 | **Tunnel transport (multiplexed WS)** | `WS /tunnel/{worker_id}` registers a *tunnel* worker (`is_tunnel_worker=True`) speaking the binary multiplexed channel framing | `/tunnel/{worker_id}` is routed to the Durable Object and classified as an **ordinary worker terminal socket**. A *partial inbound* mux codec does ship (`api/tunnel_routes.py:35-88` decodes `[channel][flags][payload]` and handles `0x00` control and `0x03` HTTP-inspect), but `tunnel_routes.py:78` folds every remaining channel — TCP `0x02` included — into a UTF-8 terminal frame, and nothing re-encodes the return direction (`do/session_runtime/io.py:422` sends plain input JSON; `encode_tunnel_input`/`encode_tunnel_control` have no production caller). So the tunnel-transport fragmentation scenario is `unserved` (`no_tunnel_websocket_route`) | The tunnel mux carries TCP-forward and HTTP-inspect channels alongside terminal bytes. Reproducing that demux inside a Durable Object has not been done; declaring it `unserved` is truthful, whereas accepting the upgrade and dropping non-terminal channels would silently lose data. | CF: `entry/registry.py:27`, `do/session_runtime/fetch.py:251,286`<br>FastAPI: `server/tunnel/fastapi_routes.py:54-57`<br>Contract: `spec/session_lifecycle_security_scenarios.json` (`fragmented_tunnel_websocket_message`) | `test_edge_divergence_matrix.py::test_edge_tunnel_path_upgrades_as_a_plain_worker_socket`<br>`::test_edge_tunnel_fragmentation_is_declared_unserved_in_the_shared_contract` |
| 12 | **Open sockets of a deleted session** | `DELETE /api/sessions/{id}` stops the runtime and drops the session's tunnel tokens. Browsers are told `worker_disconnected`, and their sockets stay open | Every socket of the session, a guest's included, is closed with `1001` "session deleted", and the id answers 404 from then on. Revoking a tunnel's tokens (`DELETE /api/tunnels/{id}/tokens`) closes nothing on either backend: a token is judged when a socket opens. It lets nobody new in at once, or here after at most 60 s if the session's object cannot be reached | The Durable Object is the session. Once it is gone there is nothing left that an open socket could show, and it would keep the object from ever going away. The 60 s are how long the object goes by what it read last in the KV registry | CF: `api/http_routes/_session.py:175`, `do/session_runtime/runtime.py:162`<br>FastAPI: `server/routes/sessions.py:254`, `server/registry.py:164` | `test_what_a_session_leaves_behind.py::test_a_session_that_is_deleted_ends_for_everybody`<br>`::test_a_link_that_is_revoked_lets_nobody_in_any_more`<br>`::test_the_tokens_end_with_the_entry` |
| 13 | **`POST /api/sessions`** | Creates a session from a connector definition and starts the connector | Returns **501** `{"error": "session_create_unsupported", "supported": false}` | A Durable Object can neither spawn a process nor hold an SSH or telnet connection, so there is no connector it could start. `POST /api/connect` describes a session whose worker comes from elsewhere | CF: `entry/route_defs.py:22`<br>FastAPI: `server/routes/sessions.py:170` | `test_edge_divergence_matrix.py::test_edge_refuses_to_create_a_session` |
| 14 | **What a tunnel's control link is good for** | Its holder is an admin of the session: may also change its visibility, delete it, and register webhooks that receive its output | The terminal: input, hijack, input mode. Managing the session takes its owner or an admin of the deployment by their own sign-in, with or without a link | The link is passed on to have somebody type. It would otherwise give away the session, and all its output | CF: `do/session_runtime/auth.py:191`<br>FastAPI: `server/app/factory_tunnel_auth.py:106`, `server/authorization.py:245` | `test_what_a_control_link_is_good_for.py` |
| 15 | **Events and recording of a deleted session** | The events were in memory only. The recording's file is moved aside: served to nobody, kept for the operator, and removed after `recording.retention_s` | Erased with the webhooks, their signing keys, the tokens and the description. What is left is when it was deleted | The recording is the list of events in the object's own database, which nobody but the deleted session could open, and which nothing would ever clear | CF: `state/store.py:219`<br>FastAPI: `packages/provide-uterm/src/provide/uterm/recording.py:306` | `test_what_deleting_erases.py` |

Paths in the *Code evidence* column are relative to
`packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/` for CF rows and
`packages/provide-uterm-server/src/provide/uterm/` for FastAPI rows, unless a
full path is given. Test ids are relative to
`packages/provide-uterm-cloudflare/tests/`.

## The TypeScript Worker

Where the Worker in `packages/provide-uterm-ts/src/cloudflare` deliberately does
something else than the one in `packages/provide-uterm-cloudflare`. Routes, wire
format, bindings and tables are the same, so that it can take over a deployment.

| # | Subject | Python Worker | TypeScript Worker | Why (intentional reason) | Code evidence | Regression test |
|---|---|---|---|---|---|---|
| T1 | **REST hijack: who sends and steps** | Whoever is an admin of the session and knows the id of the live hijack | Whoever acquired it: `409 owner_mismatch` for another caller. A hijack that a guest acquired goes by its id | A hijack id is in URLs, and so in logs. It does not say who is asking. | `hijack-routes.ts` (`requireOwn`) | `hijack-routes.test.ts`: *is nobody else, though they know the id* |
| T3 | **REST acquire in the open mode** | Allowed | `409 hijack_unavailable_in_open_mode`, as FastAPI answers | In the open mode everybody types, so a hijack would lock out nobody. | `hijack-routes.ts` (`acquire`) | `hijack-routes.test.ts`: *is not for a session that everybody types in* |
| T4 | **A browser's lease** | Runs out unless the browser asks again | The browser's `heartbeat` extends it | The frontend sends that frame for this purpose, and FastAPI extends the lease on it. | `session-messages.ts` | `session-messages.test.ts`: *lasts as long as its browser says it is there* |
| T5 | **Resuming a hijack** | Can be lost to the end of the old connection | Taken from the old connection first | The old connection often ends after the new one is there. | `session-messages.ts` | `session-messages.test.ts`: *does not lose the hijack to the connection it left* |
| T6 | **`snapshot_req` from a browser** | Not known | Passed on for who drives, and for anybody while nobody does | FastAPI serves it, and the frontend sends it. | `session-messages.ts` | `session-messages.test.ts`: *asks for the screen, unless it would answer whoever drives* |
| T7 | **How much a browser may say** | Not limited | 300 frames of input and 300 others in a second, then `rate_limited` | One socket could otherwise keep the object of a session busy for everybody else in it. | `session-messages.ts` | `session-messages.test.ts`: *is refused past so many frames in a second* |
| T8 | **Long request bodies** | Read whole, or passed over | `413` past 64 KiB | A request that is taken for one without a body does something else than its caller asked for. | `body.ts` | `worker.test.ts`: *is refused when more is said of it than is read*<br>`hijack-routes.test.ts`: *reads nothing of a body that is not sent as JSON, and refuses one that is too long* |
| T9 | **Listings of the registry** | The first 1000 entries | All of them | KV hands out a thousand keys at a time. | `registry.ts` (`listKeys`) | `registry.test.ts`: *reads a listing to its end, and goes nowhere twice* |
| T10 | **Unexpected errors** | Not caught, so what the platform makes of them is the answer | `500 internal error` as JSON with the security headers, and the text in the log | A client can read it, and what went wrong inside is nobody's business outside. | `worker.ts` (`handleRequest`) | `worker.test.ts`: *does not say what went wrong inside* |
| T11 | **A caller whose token names no role** | `JWT_DEFAULT_ROLE` is `operator` in the package's `wrangler.toml` | It is `viewer` in this one | Whoever was given no role should be able to do the least. | `packages/provide-uterm-ts/wrangler.toml` | `src/testing/workerd/worker.scenario.ts`, which runs with that file |
| T12 | **Pages of events** | As many as were asked for, of any size | Also at most 8 MiB, with `has_more` where that cut something off | An object has 128 MiB, and an event may hold a whole screen. | `event-routes.ts` (`eventPage`) | `event-routes.test.ts`: *are no more at once than the object has room for* |
| T13 | **The download of a recording** | The first 500 entries | The whole recording, up to when it was asked for | A file that ends early without saying so is taken for the whole recording. | `event-routes.ts` (`downloadRecording`) | `event-routes.test.ts`: *is downloaded whole, a line for each entry* |
| T15 | **`analyze`** | May answer with an older analysis | Answers with what the worker says to this request | The caller asked for the state of now. | `session-routes.ts` | `session-routes.test.ts`: *is what the worker answers, and not what it said before* |
| T16 | **`clear` and `restart`** | The old screen comes back from storage | The stored screen goes too | Clearing it is what was asked for. | `session-state.ts` | `session-routes.test.ts`: *is asked for again once it is cleared, and gone until then* |
| T20 | **Unreadable profiles** | One that is no JSON is left out of a listing. Asked for by its id, or in a listing if it is JSON but no profile, the request fails | They are left out of a listing, and unknown by their id | One broken entry of one user would take the profiles of everybody away. | `profiles.ts` (`load`) | `profiles.test.ts`: *is stepped over in a list when it cannot be read* |
| T22 | **`GET /api/sessions/{id}` for a guest** | The session's object answers, but the Worker asks for a login first, so a guest without one gets `401` | Answered for a valid link. All other routes of `/api/` ask for a login | Whoever may watch a session may know how it is. | `worker.ts` (`GUEST_CAPABILITY`) | `worker.test.ts`: *tells the guest of a session how it is, and nothing else* |
| T23 | **`DELETE /api/sessions`** | Clears the registry. The sessions go on, and come back to it | Every session's object erases it, and then its entry goes. Of any that are left the ids are answered, with `503` | Whoever deletes all sessions means the sessions. | `fleet.ts` (`deleteSessions`) | `worker.test.ts`: *are deleted by an admin, each by its own object, and nothing else is* |
| T24 | **A worker whose place is taken** | Its socket is closed with `1012` "worker replaced", on which it comes back | Closed with `4409` "another connection of this worker took over", as on FastAPI | Two workers of one id would go on throwing each other out. | `session.ts` (`TAKEN_OVER`) | `session-runtime.test.ts`: *gives way to the next one, which it does not outlive* |
| T25 | **Patterns to choose events by** | Read by Python's `re` | Read by ECMAScript: `(?P<name>…)`, `(?>…)` and `(?(1)…)` are `422`, and `\d` and `\w` are ASCII only | The Worker has no other engine. How much there may be to try is counted the same way. | `guards.ts` (`compileFilter`), `pattern-effort.ts` | `pattern-effort.test.ts` |
| T26 | **A registry entry that is no JSON object** | Counts as one that was deleted, so the tokens of its tunnel end | Counts as one that cannot be read, so what was known last stands | It says nothing of the session, and a deletion leaves no entry. | `registry.ts` (`readKvSession`) | `session-entry.test.ts`: *stays as it was when the entry is not an object, and is asked again soon* |
| T27 | **What a tunnel's agent is sent** | Frames as text, as any other worker | What was typed as its bytes, decisions about requests on channel `0x03`, and nothing else, as FastAPI sends them. Text from an agent closes its socket with `1003` | Those are the bytes that an agent writes to its terminal. A frame would be typed into it. | `tunnel-socket.ts` (`frameForTunnel`) | `tunnel-socket.test.ts`: *is what was typed as it is, and what was decided about a request, and nothing else* |
| T28 | **What a tunnel passes on about requests** | Any JSON object, under the type it gives itself | Only what has a type that begins with `http_` | Browsers take the rest for the session's own frames, such as that its worker has left. | `tunnel-socket.ts` (`httpMessage`) | `tunnel-socket.test.ts`: *is not passed on when it is about something else, and the next one is* |
| T29 | **Making a tunnel, and changing its tokens** | `TUNNEL_TOKEN_TTL_S` counts for rotated tokens only, and tokens stay bound to the address that made the tunnel. A name or type that is no text is taken as it is. Any session gets tokens by rotating | The setting counts for all. Rotated tokens are bound to the address that rotated them. Such a name or type is `422`. A session that is no tunnel is `404` | One setting should mean one thing. As on FastAPI, whoever asked for the tokens is who may use them. | `tunnel-routes.ts` | `tunnel-routes.test.ts`: *lasts as long as the deployment says, and at least a minute*<br>*are others once they are rotated, also after they were revoked*<br>*to rotate takes a tunnel* |

Files and tests are in `packages/provide-uterm-ts/src/cloudflare/` unless a path
is given. Run the tests with:

```bash
npm test --workspace packages/provide-uterm-ts -- src/cloudflare
```

## How to change this

**Any change to a shared protocol surface that touches edge-runtime behavior
must update this table *and* the corresponding edge test, in the same commit.**

Concretely:

1. **Adding a divergence** — add a row here with all six columns filled in, then
   add an executable test to
   `packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py`
   asserting the Cloudflare side of it. A row with an empty *Regression test*
   cell is not an accepted divergence; it is an undocumented bug. A difference
   of the TypeScript Worker from the Python one goes in its own table, with a
   test in `packages/provide-uterm-ts/src/cloudflare/`.
2. **Removing a divergence** (the edge reached parity) — delete the row and the
   test in the same commit. If the divergence is still claimed elsewhere
   (`docs/protocol-matrix.md`, `spec/*.json`), fix that too, or keep a
   parity-pinning row like row 3 so the stale claim cannot be "resolved"
   by regressing the code.
3. **Changing a divergence** — the *Why* column is the load-bearing one. If the
   reason no longer holds, the divergence is a bug, not a design choice.

Rows must state a **reason**, not a status. "Not implemented yet" is a backlog
item; it belongs in
[`docs/roadmap/uterm-risk-ranked-action-plan.md`](roadmap/uterm-risk-ranked-action-plan.md),
not here.

Tests for these rows must stay deterministic and offline: no `REAL_CF=1`, no
live Worker, no `pywrangler`. The Durable Object runtime is drivable directly
with in-memory SQLite plus WebSocket stubs — see the helpers at the top of
`test_edge_divergence_matrix.py`.
