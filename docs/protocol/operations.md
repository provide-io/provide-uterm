# Health, headers and telemetry

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

Check readiness, response headers and request correlation when operating a server.

[Health checks](#health-checks) · [Security headers](#security-headers) · [Request telemetry](#request-telemetry)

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

## Request telemetry

All five hosted servers use provide-telemetry 0.13. Python requires 0.13.1 or later.
The [shared trace cases](../../spec/telemetry_trace.json) cover one version-00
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
