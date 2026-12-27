# TypeScript server routes

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

The Node server and the [TypeScript Worker](../cloudflare-divergence-matrix.md#the-typescript-worker) are separate targets.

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
