# TypeScript server routes

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

The Node server and the [TypeScript Worker](../cloudflare-divergence-matrix.md#the-typescript-worker) are separate targets.

Use the [route inventory](#node-route-inventory) to look up an exact method and path.

## TypeScript runtime status

`uterm-ts server` of `packages/provide-uterm-ts` serves the following HTTP and WebSocket routes on Node.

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
| Session webhooks | `POST`, `GET` and `DELETE` under `/api/sessions/{id}/webhooks`; signed deliveries under [the egress rules](../../conformance/EGRESS_GUARD.md) |
| Connection profiles | the six routes under `/api/profiles`, kept in `profiles.directory` |
| Graphical targets | the five routes under `/api/graphical-targets`, with those of `[[graphical_targets]]` |
| Consoles | `POST /worker/{id}/gui/attach`; `gui/screenshot`, `click`, `type`, `key`, `drag` and the `gui/vnc` relay under a hijack lease; RFB and litevirt |
| Web interface | six pages under `ui.app_path` plus an SSH key page when gateways are configured; with `--frontend-dir`, the frontend's files below `ui.assets_path` |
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
[package README](../../packages/provide-uterm-ts/README.md#settings) lists them.

It is a server of the live matrix (`conformance/live`), and
`UTERM_TEST_BACKEND=typescript` runs the browser suites against it. CI does both,
in the jobs `live-matrix` and `multi-backend-playwright`.

`uterm-ts` has every command of `uterm`: `server`, `proxy`, `listen`, `share`,
`tunnel`, `inspect`, `watch`, `audit`, `gateway` and `ssh-key`.

Which connector types each server hosts is checked, not only said: the live matrix
uses a session of every type on every server, and
[`hosting.json`](../../conformance/live/hosting.json) names the servers that do not
host one, each with the reason.

## Node route inventory

The [server tests](../../packages/provide-uterm-ts/src/server/route-access.test.ts)
compare these routes with the running application. Paths use the default
mount points. Braces mark parameters, and a leading `*` matches the rest of a path.
The second column names the operation in the [shared API registry](../../packages/provide-uterm-ts/src/api-routes/routes.ts).
A dash means the route is outside that registry.

<details>
<summary>Health checks</summary>

| Method and path | Shared operation |
|---|---|
| `GET /api/health` | — |
| `GET /healthz` | — |
| `GET /readyz` | — |

</details>

<details>
<summary>Loopback browser sign-in</summary>

| Method and path | Shared operation |
|---|---|
| `POST /auth/ticket` | — |
| `GET /auth/ticket` | — |

</details>

<details>
<summary>Share links</summary>

| Method and path | Shared operation |
|---|---|
| `GET /s/{session_id}` | — |

</details>

<details>
<summary>Static files with a frontend directory</summary>

| Method and path | Shared operation |
|---|---|
| `GET /_terminal/{*path}` | — |
| `HEAD /_terminal/{*path}` | — |

</details>

<details>
<summary>Authenticated HTTP routes</summary>

| Method and path | Shared operation |
|---|---|
| `GET /api/approvals` | — |
| `POST /api/approvals/{request_id}/approve` | — |
| `POST /api/approvals/{request_id}/reject` | — |
| `POST /api/connect` | `tunnels.connect` |
| `GET /api/durability/capabilities` | — |
| `GET /api/fanout/groups` | — |
| `POST /api/fanout/groups` | — |
| `DELETE /api/fanout/groups/{group_id}` | — |
| `POST /api/fanout/groups/{group_id}/grants` | — |
| `POST /api/fanout/groups/{group_id}/send` | — |
| `GET /api/graphical-targets` | — |
| `POST /api/graphical-targets` | — |
| `DELETE /api/graphical-targets/{target_id}` | — |
| `GET /api/graphical-targets/{target_id}` | — |
| `PUT /api/graphical-targets/{target_id}` | — |
| `GET /api/keys` | — |
| `POST /api/keys` | — |
| `DELETE /api/keys/{key_id}` | — |
| `GET /api/metrics` | — |
| `GET /api/metrics/prometheus` | — |
| `POST /api/pam-events` | `pam_events.ingest` |
| `GET /api/previous-sessions` | — |
| `GET /api/previous-sessions/{session_id}` | — |
| `PATCH /api/previous-sessions/{session_id}` | — |
| `GET /api/profiles` | `profiles.list` |
| `POST /api/profiles` | `profiles.create` |
| `DELETE /api/profiles/{profile_id}` | `profiles.delete` |
| `GET /api/profiles/{profile_id}` | `profiles.get` |
| `PUT /api/profiles/{profile_id}` | `profiles.update` |
| `POST /api/profiles/{profile_id}/connect` | `profiles.connect` |
| `GET /api/security-posture` | — |
| `DELETE /api/sessions` | `sessions.bulk_delete` |
| `GET /api/sessions` | `sessions.list` |
| `POST /api/sessions` | `sessions.create` |
| `DELETE /api/sessions/{session_id}` | `sessions.delete` |
| `GET /api/sessions/{session_id}` | `sessions.get` |
| `PATCH /api/sessions/{session_id}` | `sessions.update` |
| `POST /api/sessions/{session_id}/analyze` | `sessions.analyze` |
| `POST /api/sessions/{session_id}/annotate` | `sessions.annotate` |
| `POST /api/sessions/{session_id}/clear` | `sessions.clear` |
| `POST /api/sessions/{session_id}/connect` | `sessions.connect` |
| `POST /api/sessions/{session_id}/disconnect` | `sessions.disconnect` |
| `GET /api/sessions/{session_id}/events` | `sessions.events` |
| `GET /api/sessions/{session_id}/events/stream` | `sessions.events_stream` |
| `GET /api/sessions/{session_id}/events/watch` | `sessions.events_watch` |
| `POST /api/sessions/{session_id}/mode` | `sessions.set_mode` |
| `GET /api/sessions/{session_id}/recording` | `sessions.recording` |
| `GET /api/sessions/{session_id}/recording/download` | `sessions.recording_download` |
| `GET /api/sessions/{session_id}/recording/entries` | `sessions.recording_entries` |
| `POST /api/sessions/{session_id}/restart` | `sessions.restart` |
| `GET /api/sessions/{session_id}/snapshot` | `sessions.snapshot` |
| `POST /api/sessions/{session_id}/viewers/revoke` | — |
| `GET /api/sessions/{session_id}/webhooks` | `sessions.webhooks.list` |
| `POST /api/sessions/{session_id}/webhooks` | `sessions.webhooks.create` |
| `DELETE /api/sessions/{session_id}/webhooks/{webhook_id}` | `sessions.webhooks.delete` |
| `POST /api/tunnels` | `tunnels.create` |
| `DELETE /api/tunnels/{tunnel_id}/tokens` | `tunnels.revoke_token` |
| `POST /api/tunnels/{tunnel_id}/tokens/rotate` | `tunnels.rotate_token` |
| `GET /app/` | — |
| `GET /app/connect` | — |
| `GET /app/inspect/{session_id}` | — |
| `GET /app/operator/{session_id}` | — |
| `GET /app/replay/{session_id}` | — |
| `GET /app/session/{session_id}` | — |
| `POST /worker/{worker_id}/disconnect_worker` | — |
| `POST /worker/{worker_id}/gui/attach` | — |
| `POST /worker/{worker_id}/hijack/acquire` | — |
| `GET /worker/{worker_id}/hijack/{hijack_id}/events` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/gui/click` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/gui/drag` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/gui/key` | — |
| `GET /worker/{worker_id}/hijack/{hijack_id}/gui/screenshot` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/gui/type` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/heartbeat` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/release` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/send` | — |
| `GET /worker/{worker_id}/hijack/{hijack_id}/snapshot` | — |
| `POST /worker/{worker_id}/hijack/{hijack_id}/step` | — |
| `POST /worker/{worker_id}/input_mode` | — |

</details>

<details>
<summary>Routes enabled by SSH gateways</summary>

| Method and path | Shared operation |
|---|---|
| `POST /api/gateway/key` | — |
| `GET /api/gateway/sessions` | — |
| `GET /api/ssh-keys` | — |
| `POST /api/ssh-keys` | — |
| `DELETE /api/ssh-keys/{*fingerprint}` | — |
| `GET /app/ssh-keys` | — |

</details>

<details>
<summary>WebSockets</summary>

| Method and path | Shared operation |
|---|---|
| `WS /tunnel/{worker_id}` | — |
| `WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc` | — |
| `WS /ws/browser/{worker_id}/term` | — |
| `WS /ws/worker/{worker_id}/term` | — |

</details>
