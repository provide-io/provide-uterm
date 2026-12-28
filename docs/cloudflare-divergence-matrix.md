# Cloudflare Divergence Matrix

Where the **Cloudflare Worker** backend deliberately behaves differently from the
**FastAPI** backend, and the executable test that pins each difference.

Use the [protocol matrix](protocol-matrix.md) to choose a transport and the
[scenario contract](../spec/session_lifecycle_security_scenarios.json) to
compare [backend status labels](parity-labels.md). For browser request
checks see [Worker security](cloudflare-security.md). Rows 3 and 4 also
document shared behavior and how to interpret missing capability flags.

Every row is backed by a test in
[the Worker test suite](../packages/provide-uterm-cloudflare/tests/). Run the matrix checks with

```bash
uv run --frozen --package provide-uterm-cloudflare --extra dev \
  pytest -q packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py
```

## Runtime boundaries

The Worker applies the same authentication rules in local and deployed
environments. Session work is isolated in evictable Durable Objects.
The Worker entry point also handles requests outside an individual session.
A per-session object alone cannot count a principal's connections across
all sessions. See [hibernation and resume](operations/cf-hibernate-resume-ux.md).

## Matrix

| # | Divergence | FastAPI behavior | Cloudflare behavior | Why (intentional reason) | Code evidence | Regression test |
|---|---|---|---|---|---|---|
| 1 | **Auth modes** | `jwt`, loopback `dev_token` and explicitly acknowledged `header` mode. API keys and webhook identity are separate options. | `jwt` **only**; any other `AUTH_MODE` raises `ValueError` at config load, so the Worker fails to boot | The Worker validates its JWT configuration independently of local bind or proxy settings. | CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py` | `test_edge_divergence_matrix.py::test_edge_rejects_every_auth_mode_except_jwt`<br>`::test_edge_accepts_jwt_auth_mode_case_insensitively`<br>`::test_edge_defaults_to_jwt_when_auth_mode_is_unset`<br>(also `test_security_hardening.py::test_config_rejects_dev_mode_in_all_environments`) |
| 2 | **Worker bearer-token length and placeholder checks** | 32-char + placeholder floor applied only on a *production-like* config (`require_jwt_in_production`, or a non-loopback bind) | Same floor applied **unconditionally** in every `ENVIRONMENT`. `WORKER_BEARER_TOKEN` is required | The Worker uses the same configuration validation for local and deployed environments. | CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py` | `test_edge_divergence_matrix.py::test_edge_bearer_token_floor_applies_in_every_environment`<br>`::test_edge_bearer_token_placeholder_rejected_in_every_environment`<br>(also `test_security_hardening.py::TestWorkerBearerTokenFloor`) |
| 3 | **`hello.hijack_control`** (shared behavior) | `"ws"`; WS `hijack_request` / `hijack_release` / `hijack_step` served | `"ws"`; the same three WS frames served, with the same admin/owner fencing | Clients can use [WebSocket lease controls](protocol-matrix.md#hijack-control) on both backends. | CF hello emitters: `do/session_runtime/fetch.py`, `do/session_runtime/lifecycle.py`, `api/ws_routes.py`<br>CF WS handler: `api/ws_routes.py`<br>FastAPI: `server/bridge/routes/websockets_impl.py` | `test_edge_divergence_matrix.py::test_edge_hello_advertises_ws_hijack_control`<br>`::test_edge_never_emits_a_rest_hijack_refusal_code`<br>(WS hijack served end-to-end: `test_owned_input_fencing_hijack_tunnel.py::test_browser_hijack_control_is_public_and_owner_fenced`) |
| 4 | **`hello.mcp_supported` / `hello.vnc_supported`** | Both default to `true` | Both keys **absent** from every `hello` the Worker emits | Clients must handle omitted flags. The Worker does not provide the Python MCP or RFB services. | CF: `do/session_runtime/fetch.py`, `do/session_runtime/lifecycle.py`, `api/ws_routes.py`<br>FastAPI: `server/bridge/frames.py` | `test_edge_divergence_matrix.py::test_edge_hello_omits_mcp_and_vnc_capability_flags` |
| 5 | **VNC / RFB browser relay** | `WS /worker/{id}/hijack/{hijack_id}/gui/vnc` — authz + RFB frame filter, optional upstream dial | No such route; the path 404s. No RFB implementation ships in the Worker at all | The relay proxies a long-lived binary stream to an operator-supplied upstream host. That is a Worker-outbound socket to an arbitrary address with no egress control — deliberately not offered at the edge. | CF: no route in `entry/registry.py`; DO dispatch falls through to 404 at `api/http_routes/_dispatch.py`<br>FastAPI: `server/bridge/routes/ws_gui_vnc.py` | `test_edge_divergence_matrix.py::test_edge_has_no_vnc_rfb_relay_route`<br>`::test_edge_ships_no_rfb_implementation` |
| 6 | **`/api/lifecycle/browser-quota`** | Per-principal browser quota is enforced inside the hub on WS connect, with setup rollback | Route returns **501** `{"error": "per_principal_browser_quota_unsupported", "supported": false}` | Quota is *per principal across sessions*. A Durable Object is per session and cannot see another session's connection count, so the edge cannot enforce it — and silently accepting would be a false security guarantee. | CF: `entry/handlers.py`<br>FastAPI: `server/bridge/hub/connection.py` | `test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/browser-quota-per_principal_browser_quota_unsupported]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract` |
| 7 | **`/api/lifecycle/governance`** | Configured signed governance (policy / authz / audit webhooks) gates input, failing closed when the policy service is unavailable | Route returns **501** `{"error": "unsupported_governance", "supported": false}` | Governance requires a signed, synchronous outbound webhook on the input path. That is not wired at the edge, and a fail-*open* stand-in would defeat the control's purpose. | CF: `entry/handlers.py`<br>FastAPI: `server/config_schema.py` (`GovernanceConfig`) | `test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/governance-unsupported_governance]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract` |
| 8 | **`/api/lifecycle/capabilities`** | No such route (the FastAPI backend supports both capabilities, so it has nothing to refuse) | Returns 200 with `browser_quota.supported: false` and `governance.supported: false`, each naming its `refusal_route` | Clients must be able to *discover* rows 6 and 7 before attempting them, rather than probing for a 501. The document is the edge's machine-readable half of this table. | CF: `entry/handlers.py` | `test_worker_route_defs.py::test_lifecycle_capabilities_publish_explicit_edge_refusals` |
| 9 | **`/api/health` payload** | `status`, `ok`, `ready`, `service`, `version`, `uptime_s`, `active_sessions`, `control_plane_backend`, `features`; 503 while starting | Worker entry: `{ok, service, environment}`. Durable Object: `{ok, service}`. Always 200 | These checks identify the Worker or session object. They do not report FastAPI process or registry statistics. | CF: `entry/handlers.py`, `api/http_routes/_dispatch.py`<br>FastAPI: `server/routes/health.py` | `test_edge_divergence_matrix.py::test_edge_worker_health_payload_is_minimal`<br>`::test_edge_durable_object_health_payload_is_minimal`<br>(also `test_http_routes_coverage.py::test_health_endpoint`) |
| 10 | **Hibernation + resume-token recovery** | No equivalent. The hub process holds sessions in memory for its lifetime; `hello.resume_supported` reflects whether a `resume_store` was configured | On wake the Durable Object restores state from storage and WebSocket attachments. Browser token resume defaults to enabled and follows `RESUME_ENABLED`. | This is a runtime property of Durable Objects, not a design choice — but the *recovery contract* is. Losing a hijack lease or a socket's role to an eviction the client never observed would be a silent authorization change, so both are made durable. | CF: `do/session_runtime/lifecycle.py`, `state/store.py`<br>UX contract: [`docs/operations/cf-hibernate-resume-ux.md`](operations/cf-hibernate-resume-ux.md)<br>FastAPI: `server/bridge/routes/websockets_impl.py` | `test_hibernate_wake_contract.py::test_hibernate_wake_restores_lease_and_broadcasts_via_get_websockets`<br>`::test_hibernate_wake_rebuilds_browser_owner_and_worker_generation`<br>`::test_socket_role_not_identity_after_hibernate` |
| 11 | **Tunnel transport (multiplexed WS)** | `WS /tunnel/{worker_id}` registers a *tunnel* worker (`is_tunnel_worker=True`) speaking the binary multiplexed channel framing | `/tunnel/{worker_id}` is routed to the Durable Object and classified as an **ordinary worker terminal socket**. A *partial inbound* mux codec does ship (`api/tunnel_routes.py:35-88` decodes `[channel][flags][payload]` and handles `0x00` control and `0x03` HTTP-inspect), but `tunnel_routes.py:78` folds every remaining channel — TCP `0x02` included — into a UTF-8 terminal frame, and nothing re-encodes the return direction (`do/session_runtime/io.py:422` sends plain input JSON; `encode_tunnel_input`/`encode_tunnel_control` have no production caller). So the tunnel-transport fragmentation scenario is `unserved` (`no_tunnel_websocket_route`) | The edge codec only handles part of the multiplexed protocol. See the [tunnel endpoints](protocol-matrix.md#tunnel-endpoints) before selecting a transport. | CF: `entry/registry.py`, `do/session_runtime/fetch.py`<br>FastAPI: `server/tunnel/fastapi_routes.py`<br>Contract: `spec/session_lifecycle_security_scenarios.json` (`fragmented_tunnel_websocket_message`) | `test_edge_divergence_matrix.py::test_edge_tunnel_path_upgrades_as_a_plain_worker_socket`<br>`::test_edge_tunnel_fragmentation_is_declared_unserved_in_the_shared_contract` |

Paths in the *Code evidence* column are relative to
`packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/` for CF rows and
`packages/provide-uterm-server/src/provide/uterm/` for FastAPI rows, unless a
full path is given. Test ids are relative to
`packages/provide-uterm-cloudflare/tests/`.

## How to change this

**Any change to a shared protocol surface that touches edge-runtime behavior
must update this table *and* the corresponding edge test, in the same commit.**

Concretely:

1. **Adding a divergence** — add a row here with all six columns filled in, then
   add an executable test to
   `packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py`
   asserting the Cloudflare side of it. A row with an empty *Regression test*
   cell is not an accepted divergence; it is an undocumented bug.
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
