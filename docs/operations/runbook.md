# On-Call Runbook

This runbook is for incident triage of the Python FastAPI server. See [service objectives](slo.md) and the [release checklist](../release-governance.md) for promotion decisions.

## Alert thresholds

- `auth_failures_http_total` or `auth_failures_ws_total` spikes:
  - Warning: > 50 failures in 5 minutes
  - Critical: > 200 failures in 5 minutes
- Elevated server errors:
  - Warning: `http_requests_5xx_total` delta > 20 in 5 minutes
  - Critical: `http_requests_5xx_total` delta > 100 in 5 minutes
- Reconnect instability (from load probes / external monitors):
  - Warning: p95 reconnect > 2.5 s
  - Critical: p99 reconnect > 6.0 s

## Immediate triage

1. Confirm service health:
   - `GET /healthz` (public minimal health probe)
   - `GET /readyz` (readiness, 503 while unavailable)
   - `GET /api/health` (unauthenticated rich health probe: 503 until ready, then 200 with `version`, `uptime_s`, `active_sessions`, `control_plane_backend` and `features`)
2. Confirm durability posture:
   - `GET /api/durability/capabilities` (authenticated)
   - If `ha_safe` is `false`, verify the deployment has only one active FastAPI control-plane instance.
   - The [capability report](../../packages/provide-uterm-server/src/provide/uterm/server/app/control_plane.py)
     lists resume tokens as durable with SQLite, along with registered SSH keys
     when an [SSH gateway](../decisions/ard-ssh-gateway-login.md) is configured.
     In memory mode, registered keys are process-local. Tunnel tokens, webhook registrations,
     fan-out groups, approvals, leases, arbitration and registry runtime state remain
     process-local. [PAM capture persistence](recording-data-handling.md#session-persistence) is separate.
3. Pull request counters:
   - `GET /api/metrics` (authenticated)
   - Focus counters:
     - `hijack_conflicts_total`
     - `hijack_lease_expiries_total`
     - `ws_disconnect_total`
     - `ws_disconnect_worker_total`
     - `ws_disconnect_browser_total`
4. Correlate failing calls with request IDs:
   - use `x-request-id` response header from failed requests
   - filter logs with `request_id=<id>`

## Logging a program in: API keys

A monitor, a script or a CI job logs in with an API key. Set
`auth.api_keys_enabled = true`; it works beside a person's login in the modes
`dev_token`, `jwt` and `header`. In `webhook` mode a key logs nobody in: the
identity webhook is told the `X-API-Key` header and decides.

An admin whose own login has a tenant (the `tenant_id` claim, or the
`x-uterm-tenant` header in `header` mode) makes one. The key belongs to that
tenant; an admin without one is refused with 403. For a monitor, which only
reads, the scope is `viewer`:

```bash
curl -X POST "$UTERM_URL/api/keys" \
  -H "Authorization: Bearer $ADMIN_JWT" -H "Content-Type: application/json" \
  -d '{"name": "prometheus", "scopes": ["viewer"], "expires_in_s": 7776000}'
```

- `scopes`: at least one of `viewer`, `operator`, `admin`. The key has the
  highest of them as its role.
- `expires_in_s`: 60 or more. Without it the key never expires.
- `key` in the answer is shown this one time. Keep it as a secret; `key_id`
  names it from then on.

The program sends the key as `X-API-Key`, not as `Authorization: Bearer`, which
is for tokens:

```bash
curl -H "X-API-Key: $UTERM_API_KEY" "$UTERM_URL/api/metrics"
curl -H "X-API-Key: $UTERM_API_KEY" "$UTERM_URL/api/metrics/prometheus"
```

`GET /api/keys` lists the keys with their expiry and last use, and
`DELETE /api/keys/<key_id>` revokes one at once. Keys are kept in the server's
memory: after a restart every one of them has to be made again. That is also why
the mode `api_key`, in which nothing but a key logs in, is only for a server that
is embedded in a program which fills the key store itself.

## Common incidents

### Auth failures spike

1. Check deployment auth mode/config changes.
2. Verify JWT issuer/audience and system clock skew.
3. Confirm cookie policy changes at edge/proxy.
4. Roll back auth config to last known-good RC if user lockout is ongoing.

### 5xx increase

1. Identify dominant failing endpoint path.
2. Check backend connector/session status for affected sessions.
3. Restart only impacted sessions before considering full service restart.
4. If regression is tied to latest RC, execute rollback drill procedure.

### Reconnect instability

1. Use the [authenticated load and restart probes](slo.md#how-to-refresh) against an isolated test session. A restart interrupts the session.
2. Compare reconnect p95/p99 against SLO targets.
3. If p99 exceeds target, pause promotion and triage connector lifecycle regressions.

### Unexpected token, webhook, or fan-out loss after restart

1. Check `GET /api/durability/capabilities`.
2. If the lost state appears in `process_local_state`, this is expected for the FastAPI backend after restart or failover.
3. Keep the FastAPI deployment single-active. Do not add active-active replicas behind a load balancer to recover this state.
4. Both memory and SQLite report `ha_safe=false`. Recreate required state through the application's normal workflows. Check the [Cloudflare differences](../cloudflare-divergence-matrix.md) before considering another backend.

### Audit integrity alarm

Preserve the log and saved checkpoint, then follow [audit verification](../worm-audit.md).
The server can continue accepting requests after a mismatch.

## Rollback trigger

Execute rollback when either condition is true:
- Sev1/Sev2 incident persists beyond 15 minutes with no clear mitigation.
- SLO breach persists for 30 minutes after first mitigation attempt.
