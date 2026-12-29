# Worker behavior and regression tests

[Documentation](../README.md) / [Worker comparison](../cloudflare-divergence-matrix.md)

These cases compare FastAPI and the Python Worker. See the
[TypeScript differences](worker-typescript.md) for the second implementation.

Python implementation paths are relative to
`packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/` or
`packages/provide-uterm-server/src/provide/uterm/`. Worker tests live under
`packages/provide-uterm-cloudflare/tests/`.

## 1. Authentication modes

**FastAPI** — `jwt`, `dev_token` (loopback-gated stub IdP), `header` (proxy-trust, loopback or `trusted_proxy_ips`), `api_key`, `webhook`

**Python Worker** — `jwt` **only**; any other `AUTH_MODE` raises `ValueError` at config load, so the Worker fails to boot

Every non-`jwt` mode is safe only because it can be pinned to a loopback bind or a trusted proxy hop. The Worker has neither, so those modes would be an unauthenticated admin bypass on the public internet.

<details>
<summary>Implementation and regression tests</summary>

CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py:202-222`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py:143-197`

`test_edge_divergence_matrix.py::test_edge_rejects_every_auth_mode_except_jwt`<br>`::test_edge_accepts_jwt_auth_mode_case_insensitively`<br>`::test_edge_defaults_to_jwt_when_auth_mode_is_unset`<br>(also `test_security_hardening.py::test_config_rejects_dev_mode_in_all_environments`)

</details>

## 2. Worker token requirements

**FastAPI** — 32-char + placeholder floor applied only on a *production-like* config (`require_jwt_in_production`, or a non-loopback bind)

**Python Worker** — Same floor applied **unconditionally** to `WORKER_BEARER_TOKEN`, in every `ENVIRONMENT`

The floor guards an edge auth boundary that is reachable from the internet the moment it is deployed. There is no `ENVIRONMENT` in which a weak Worker token is contained.

<details>
<summary>Implementation and regression tests</summary>

CF: `packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py:289-298`<br>FastAPI: `packages/provide-uterm-server/src/provide/uterm/server/app/auth.py:103-99`

`test_edge_divergence_matrix.py::test_edge_bearer_token_floor_applies_in_every_environment`<br>`::test_edge_bearer_token_placeholder_rejected_in_every_environment`<br>(also `test_security_hardening.py::TestWorkerBearerTokenFloor`)

</details>

## 3. WebSocket control

**FastAPI** — `"ws"`; WS `hijack_request` / `hijack_release` / `hijack_step` served

**Python Worker** — `"ws"`; the same three WS frames served, with the same admin/owner fencing

Both backends advertise WebSocket control and handle all three frames. Keep this regression check when changing either hello.

<details>
<summary>Implementation and regression tests</summary>

CF hello: `api/_hello.py:38`<br>CF WS handler: `api/ws_routes.py:147,226`<br>FastAPI: `server/bridge/routes/websockets_impl.py:335`

`test_edge_divergence_matrix.py::test_edge_hello_advertises_ws_hijack_control`<br>`::test_edge_never_emits_a_rest_hijack_refusal_code`<br>(WS hijack served end-to-end: `test_owned_input_fencing_hijack_tunnel.py::test_browser_hijack_control_is_public_and_owner_fenced`)

</details>

## 4. MCP and VNC flags

**FastAPI** — Both default to `true`

**Python Worker** — Both keys **absent** from every `hello` the Worker emits

The Worker provides neither an MCP server nor an RFB relay. Clients treat omitted capabilities as unavailable.

<details>
<summary>Implementation and regression tests</summary>

CF: `api/_hello.py:23`<br>FastAPI: `server/bridge/frames.py:279-280`

`test_edge_divergence_matrix.py::test_edge_hello_omits_mcp_and_vnc_capability_flags`

</details>

## 5. Browser VNC relay

**FastAPI** — `WS /worker/{id}/hijack/{hijack_id}/gui/vnc` — authz + RFB frame filter, optional upstream dial

**Python Worker** — No such route; the path 404s. No RFB implementation ships in the Worker at all

The relay proxies a long-lived binary stream to an operator-supplied upstream host. That is a Worker-outbound socket to an arbitrary address with no egress control — deliberately not offered at the edge.

<details>
<summary>Implementation and regression tests</summary>

CF: no route in `entry/registry.py:24-30`; DO dispatch falls through to 404 at `api/http_routes/_dispatch.py:86`<br>FastAPI: `server/bridge/routes/ws_gui_vnc.py:154`

`test_edge_divergence_matrix.py::test_edge_has_no_vnc_rfb_relay_route`<br>`::test_edge_ships_no_rfb_implementation`

</details>

## 6. Browser quota

**FastAPI** — Per-principal browser quota is enforced inside the hub on WS connect, with setup rollback

**Python Worker** — Route returns **501** `{"error": "per_principal_browser_quota_unsupported", "supported": false}`

Quota is *per principal across sessions*. A Durable Object is per session and cannot see another session's connection count, so the edge cannot enforce it — and silently accepting would be a false security guarantee.

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/handlers.py:173-179`<br>FastAPI: `server/bridge/hub/connection.py:387,416`

`test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/browser-quota-per_principal_browser_quota_unsupported]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract`

</details>

## 7. Governance

**FastAPI** — Configured signed governance (policy / authz / audit webhooks) gates input, failing closed when the policy service is unavailable

**Python Worker** — Route returns **501** `{"error": "unsupported_governance", "supported": false}`

Governance requires a signed, synchronous outbound webhook on the input path. That is not wired at the edge, and a fail-*open* stand-in would defeat the control's purpose.

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/handlers.py:173-179`<br>FastAPI: `server/config_schema.py:543` (`GovernanceConfig`)

`test_worker_route_defs.py::test_lifecycle_unsupported_capability_routes_return_501[/api/lifecycle/governance-unsupported_governance]`<br>`test_edge_divergence_matrix.py::test_edge_lifecycle_refusals_match_the_shared_contract`

</details>

## 8. Lifecycle capabilities

**FastAPI** — No such route (the FastAPI backend supports both capabilities, so it has nothing to refuse)

**Python Worker** — Returns 200 with `browser_quota.supported: false` and `governance.supported: false`, each naming its `refusal_route`

Clients must be able to *discover* rows 6 and 7 before attempting them, rather than probing for a 501. The document is the edge's machine-readable half of this table.

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/handlers.py:158-172`

`test_worker_route_defs.py::test_lifecycle_capabilities_publish_explicit_edge_refusals`

</details>

## 9. Health response

**FastAPI** — `status`, `ok`, `ready`, `service`, `version`, `uptime_s`, `active_sessions`, `control_plane_backend`, `features`; 503 while starting

**Python Worker** — Worker entry: `{ok, service, environment}`. Durable Object: `{ok, service}`. Always 200

A Worker isolate has no process start time (no `uptime_s`), no cross-session registry (no `active_sessions`), and no control-plane backend choice. There is also no "starting" state to report — the isolate either serves the request or does not exist.

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/handlers.py:153-154`, `api/http_routes/_dispatch.py:48-93`<br>FastAPI: `server/routes/health.py:125-98`

`test_edge_divergence_matrix.py::test_edge_worker_health_payload_is_minimal`<br>`::test_edge_durable_object_health_payload_is_minimal`<br>(also `test_http_routes_coverage.py::test_health_endpoint`)

</details>

## 10. Hibernation and resume

**FastAPI** — No equivalent. The hub process holds sessions in memory for its lifetime; `hello.resume_supported` reflects whether a `resume_store` was configured

**Python Worker** — Cloudflare may evict a Durable Object with WebSockets still open. On wake, `browser_sockets` / `worker_ws` / the hijack session are empty and are rebuilt by the new runtime's constructor from DO SQLite plus per-socket `serializeAttachment`. Resume is on unless `RESUME_ENABLED` is false

This is a runtime property of Durable Objects, not a design choice — but the *recovery contract* is. Losing a hijack lease or a socket's role to an eviction the client never observed would be a silent authorization change, so both are made durable.

<details>
<summary>Implementation and regression tests</summary>

CF: `do/session_runtime/lifecycle.py:196`, `do/session_runtime/io.py:294`, `state/store.py:577`<br>UX contract: [`docs/operations/cf-hibernate-resume-ux.md`](../operations/cf-hibernate-resume-ux.md)<br>FastAPI: `server/bridge/routes/websockets_impl.py:341`

`test_hibernate_wake_contract.py::test_hibernate_wake_restores_lease_and_broadcasts_via_get_websockets`<br>`::test_hibernate_wake_rebuilds_browser_owner_and_worker_generation`<br>`::test_socket_role_not_identity_after_hibernate`<br>`test_session_after_hibernation.py`

</details>

## 11. Tunnel transport

**FastAPI** — `WS /tunnel/{worker_id}` registers a *tunnel* worker (`is_tunnel_worker=True`) speaking the binary multiplexed channel framing. Of the control channel it takes the input mode of an `open` and a `snapshot`

**Python Worker** — `/tunnel/{worker_id}` is a worker's socket whose attachment says that a tunnel's agent is at the other end. The frames are the same both ways: what is typed goes out on channel `0x01`, the commands of the HTTP inspection on `0x03`, and nothing else (`api/tunnel_routes.py:45`). Of the control channel the input mode of an `open` and a `snapshot` are **not read**, and a message in fragments has no proof, so that scenario is `unserved` (`no_tunnel_websocket_route`)

The session keeps the screen from the terminal's own output, and its input mode is set over the API. Fragments are put together by the platform before the object sees a message, which nothing here can test.

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/registry.py:28`, `do/session_runtime/fetch.py:359`, `do/session_runtime/ws_helpers.py:307`<br>FastAPI: `tunnel/fastapi_routes.py:66`<br>Contract: `spec/session_lifecycle_security_scenarios.json` (`fragmented_tunnel_websocket_message`)

`test_what_a_tunnel_agent_is_sent.py::test_what_is_typed_comes_on_the_terminals_channel`<br>`test_edge_divergence_matrix.py::test_edge_tunnel_control_channel_sets_no_mode_and_no_screen`<br>`::test_edge_tunnel_fragmentation_is_declared_unserved_in_the_shared_contract`

</details>

## 12. Socket closure on deletion

**FastAPI** — `DELETE /api/sessions/{id}` stops the runtime and drops the session's tunnel tokens. Browsers are told `worker_disconnected`, and their sockets stay open

**Python Worker** — Every socket of the session, a guest's included, is closed with `1001` "session deleted", and the id answers 404 from then on. Revoking a tunnel's tokens (`DELETE /api/tunnels/{id}/tokens`) lets nobody new in and closes what they opened, on both (see row 25)

The Durable Object is the session. Once it is gone there is nothing left that an open socket could show, and it would keep the object from ever going away

<details>
<summary>Implementation and regression tests</summary>

CF: `api/http_routes/_session.py:186`, `do/session_runtime/runtime.py:174`<br>FastAPI: `server/routes/sessions.py:255`, `server/registry.py:544`

`test_what_a_session_leaves_behind.py::test_a_session_that_is_deleted_ends_for_everybody`<br>`::test_the_tokens_end_with_the_entry`

</details>

## 13. Session creation

**FastAPI** — Creates a session from a connector definition and starts the connector

**Python Worker** — Returns **501** `{"error": "session_create_unsupported", "supported": false}`

A Durable Object can neither spawn a process nor hold an SSH or telnet connection, so there is no connector it could start. `POST /api/connect` describes a session whose worker comes from elsewhere

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/route_defs.py:24`<br>FastAPI: `server/routes/sessions.py:171`

`test_edge_divergence_matrix.py::test_edge_refuses_to_create_a_session`

</details>

## 14. Events and recordings after deletion

**FastAPI** — The events were in memory only. The recording's file is moved aside: served to nobody, kept for the operator, and removed after `recording.retention_s`

**Python Worker** — Erased with the webhooks, their signing keys, the tokens and the description. What is left is when it was deleted

The recording is the list of events in the object's own database, which nobody but the deleted session could open, and which nothing would ever clear

<details>
<summary>Implementation and regression tests</summary>

CF: `state/store.py:239`<br>FastAPI: `packages/provide-uterm/src/provide/uterm/recording.py:306`

`test_what_deleting_erases.py`

</details>

## 15. Bulk deletion filters

**FastAPI** — `filter.state` and `filter.older_than_s`; `422` for any other field

**Python Worker** — `filter.state` only, which may be `waiting` too; `422` for any other field. Sessions whose object could not be asked stay listed, and are named in `failed`

The registry does not say since when a session has been stopped, and it lists a session before its worker comes

<details>
<summary>Implementation and regression tests</summary>

CF: `api/_delete_sessions.py:50`<br>FastAPI: `server/routes/sessions.py:128`

`test_delete_many_sessions.py`

</details>

## 16. Guest API access

**FastAPI** — Every route under `/api/sessions/{id}` that his link's role allows

**Python Worker** — Of these `GET /api/sessions/{id}` only, and `401` for the others. The terminal, its hijack and its input mode are his on both backends

His link is for the terminal as it is now. The events and the recording reach back to before he had it

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/route_defs.py:106`<br>FastAPI: `server/app/factory_tunnel_auth.py:37`

`test_nobody_wakes_an_object_unasked.py::test_a_guest_may_ask_how_the_session_is`<br>`::test_a_guest_who_did_not_sign_in_may_ask_nothing_else`

</details>

## 17. Event watch timing

**FastAPI** — Waits up to `timeout_ms` for events that happen from now on

**Python Worker** — Answers at once with the newest events that are wanted, oldest of them first. `timeout_ms` means nothing, and who asks again gets the same ones again: `events/stream?after_seq=` goes on from where it was

A request that waits keeps the object awake, which costs, and holds up its hibernation

<details>
<summary>Implementation and regression tests</summary>

CF: `api/http_routes/_session.py:109`<br>FastAPI: `server/registry.py:634`

`test_what_a_watch_shows.py`

</details>

## 18. Outbound hostname checks

**FastAPI** — Resolved first. One that leads to an internal address is refused, and the request goes to an address that was looked at

**Python Worker** — Asked as it is. Refused are addresses in every spelling, `localhost`, the name of the metadata service and names of a single part, as on the hosted server when `security.egress_proxy_url` is set

A Worker cannot resolve a name or choose the address that `fetch` connects to. Cloudflare connects it to no private address

<details>
<summary>Implementation and regression tests</summary>

CF: `do/_outbound.py:30`<br>FastAPI: `server/webhooks.py:654`

`test_edge_divergence_matrix.py::test_edge_does_not_know_where_a_name_leads`<br>`test_where_the_shell_may_go.py`

</details>

## 19. Shell access

**FastAPI** — An admin, one of a tenant included

**Python Worker** — An admin without a tenant only

The hosted server's shell runs beside the sessions. At the edge its commands reach every session and the registry, of whatever tenant, without asking who types them

<details>
<summary>Implementation and regression tests</summary>

CF: `do/session_runtime/auth.py:247`, `entry/handlers.py:106`<br>FastAPI: `server/authorization.py:468`

`test_edge_divergence_matrix.py::test_edge_has_a_shell_for_an_admin_of_everything_only`<br>`test_what_is_made_is_of_a_tenant.py::test_only_an_admin_without_a_tenant_has_a_shell`

</details>

## 20. Missing session pages

**FastAPI** — `404`, as for an id that nobody has

**Python Worker** — The page, which is the same for every id. What it asks the API for is `404`

The page is a file with the id that was asked for in it. Asking the session's object first would wake it for every page

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/spa.py:31`<br>FastAPI: `server/routes/pages.py`

`test_edge_divergence_matrix.py::test_edge_has_the_same_page_for_every_session_id`

</details>

## 21. Terminal socket refusal

**FastAPI** — `403`, whether the session is not for the caller or is not there

**Python Worker** — `404` where the session is not there for the caller, `403` where it is and is not for his role

The object says of a session that is not there what it says over HTTP

<details>
<summary>Implementation and regression tests</summary>

CF: `do/session_runtime/fetch.py:322`<br>FastAPI: `server/ws_denial.py`

`test_edge_divergence_matrix.py::test_edge_refuses_a_terminal_before_it_opens`

</details>

## 22. Roles for session routes

**FastAPI** — Whoever may read the session gets the screen and the events of a hijack, and may `analyze`. `disconnect_worker` and `DELETE` are for an admin. `send` and `step` with the id of a hijack that ended are `404`

**Python Worker** — The screen and the events of a hijack take an admin of the session. `analyze`, `disconnect_worker` and `DELETE` are for its owner or an admin. `send` and `step` are then `403 not_hijack_owner`

The routes under `hijack/` are for whoever may make a hijack, and an owner may end what is his.

<details>
<summary>Implementation and regression tests</summary>

CF: `api/http_routes/_hijack.py:88`<br>FastAPI: `server/authorization.py`

`test_a_session_is_of_a_tenant.py::test_everybody_gets_at_a_door_what_the_hosted_server_gives_them`

</details>

## 23. Administrator email mapping

**FastAPI** — None. The role is in the token, or `auth.jwt_default_role` gives it to everybody

**Python Worker** — `JWT_ADMIN_EMAILS` lists who is an admin by the `email` of their token, unless `email_verified` is not true or the token is a service's

A token of Cloudflare Access says who somebody is, and has a role only if an identity provider was set up to pass one on. Without an admin nobody has a shell or sees what nobody described

<details>
<summary>Implementation and regression tests</summary>

CF: `auth/jwt.py:423`, `config.py:57`<br>FastAPI: `server/auth.py:198`

`test_an_admin_by_address.py`

</details>

## 24. SSH gateway login

**FastAPI** — With `[[auth.gateways]]`, a gateway asks `/api/gateway/*` whose key it was shown, and people register their keys at `/api/ssh-keys` and `/app/ssh-keys`

**Python Worker** — None of these routes: each answers like a path that there is not, whatever the caller shows

People sign in at the edge through Cloudflare Access. A key that lets somebody in beside it would be a second way in, which Access neither sees nor can end

<details>
<summary>Implementation and regression tests</summary>

CF: `entry/handlers.py:264`<br>FastAPI: `server/gateway_login.py:116`, `server/routes/ssh_keys.py:56`

`test_edge_divergence_matrix.py::test_edge_has_no_login_through_an_ssh_gateway`

</details>

## 25. Revocation during use

**FastAPI** — Judged again when a link, a key, an owner, a role or the visibility changes, and when a sign-in ends (see [security considerations](../security-considerations.md#what-is-open-ends-with-the-right-to-it)). A policy engine is asked again, and waited for for up to 5 minutes

**Python Worker** — The same rule and the same close codes for a terminal, a lease and a tunnel's agent. No owner ever changes here, and there is no key and no policy engine to ask. Whatever comes to `/ws/worker` and `/ws/raw` with the tunnel's own token ends with it like an agent. While the registry does not answer, a link and an agent's token are taken to be as they were, a link until it expires. When the session's object cannot be reached, what was revoked ends after at most 60 s. A lease is renewed by whoever took it alone

The object goes by what it read last in the KV registry, for at most 60 s. It sleeps between two messages, so an alarm wakes it for the next end

<details>
<summary>Implementation and regression tests</summary>

CF: `do/session_runtime/withdrawal.py:115`, `auth/visitor.py`<br>FastAPI: `server/withdrawal.py`, `server/withdrawal_judge.py:89`

`test_what_is_open_ends_with_the_right_to_it.py`<br>`test_a_sign_in_ends_with_what_it_opened.py`<br>`test_what_a_session_leaves_behind.py::test_a_link_that_is_revoked_lets_nobody_in_any_more_also_when_the_object_was_not_told`

</details>

## 26. Request body limits

**FastAPI** — `413` past 2 MiB, whoever asks and for whatever

**Python Worker** — `413` past the same length, once it is known who asks and that they may, and only where the body is read. No more of it is read than that

The Worker reads a body where it needs one, and hands on one that is for a session's object

<details>
<summary>Implementation and regression tests</summary>

CF: `api/_body.py:47`<br>FastAPI: `server/body_limit.py:28`

`test_how_long_a_body_may_be.py`

</details>
