# provide-uterm-cloudflare

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

This package runs the Python [uterm](../../README.md) control plane on
Cloudflare Workers. The [TypeScript Worker](../provide-uterm-ts/README.md#the-cloudflare-worker)
is a separate implementation. Compare their [runtime differences](../../docs/cloudflare-divergence-matrix.md#the-typescript-worker).

## What it does

Each terminal session gets its own Durable Object (`SessionRuntime`). The DO arbitrates WebSocket traffic between the runtime worker connector and browser clients, stores hijack leases and snapshots in SQLite, and publishes events to all connected browsers. A fleet-wide session list is maintained in Workers KV.

## Prepare a checkout

Deploy from this branch or the release tag you intend to run. Wrangler needs
the repository build scripts, UI and package sources. Follow the [local setup](#local-development)
through the vendor step first. See [edge security](../../docs/cloudflare-security.md)
and [runtime internals](docs/cf-do-architecture.md).

### Deploy

The worker entrypoint is `src/worker_entry.py` (referenced by `main` in
`wrangler.toml`). It lives at the package `src/` root on purpose: wrangler bundles
the directory of the `main` file, so anchoring it there preserves the full
`provide/uterm/cloudflare/` tree in the bundle and the worker's qualified imports
resolve as-is.

Pyodide needs a flat vendor tree of the pure-Python dependencies
(`structlog`, `provide.telemetry` and the `provide.uterm.*` modules). Build
the frontend first, then run the [vendor helper](../../.ci/vendor_cf_worker.sh)
from the same checkout. Without the built assets, pages return `503`.
Use Wrangler directly because `pywrangler deploy` would replace the vendor
tree with a layout this Worker cannot import.

Before deploying, configure your own Worker name, KV namespace, issuer,
audience, JWKS URL and role policy in [wrangler.toml](wrangler.toml). The
checked-in values identify a specific deployment. Authenticate Wrangler with
your own account and run from `packages/provide-uterm-cloudflare`.

```bash
npx wrangler deploy --dry-run
npx wrangler secret put WORKER_BEARER_TOKEN
npx wrangler secret put WEBHOOK_SECRET_KEY
npx wrangler secret put JWT_ADMIN_EMAILS
npx wrangler deploy
```

Use an independent high-entropy worker token of at least 32 characters. Set
`WEBHOOK_SECRET_KEY` to a base64-encoded 32-byte key for application-level
encryption of stored webhook signing secrets. Without that key the Worker
stores signing secrets without this additional encryption.
Set `JWT_ADMIN_EMAILS` to a comma-separated list of administrator addresses.
Only administrators can use `ushell`.

## Key features

- **Durable Object per session** — `SessionRuntime` DO holds all session state (leases, snapshots, event sequence) in SQLite.
- **Fleet-wide session registry** — `GET /api/sessions` lists visible records in `SESSION_REGISTRY`, including waiting sessions. Only administrators can access a session whose entry is missing or unreadable.
- **CF Access JWT auth** — the Worker validates JWTs via JWKS. `JWT_DEFAULT_ROLE` supplies a fallback role and `JWT_ADMIN_EMAILS` grants admin access by address.
- **Hijack REST API** — start with `POST /worker/{worker_id}/hijack/acquire`. Use the returned `hijack_id` under `/worker/{worker_id}/hijack/{hijack_id}/` for `POST send`, `POST release` and `GET snapshot`.
- **WebSocket proxy** — three terminal endpoints per session
  - `/ws/worker/{worker_id}/term` — runtime worker data and control frames
  - `/ws/browser/{worker_id}/term` — browser data and control frames
  - `/ws/raw/{worker_id}/term` — raw stream mode for `uterm listen`, the telnet gateway
- **Hibernation-safe** — uses CF WebSocket Hibernation API; state survives DO sleep/wake cycles.
- **WS session resumption** — reconnecting browsers can present a one-time token. The current role limits what they can reclaim. See [resume settings](../../docs/operations/cf-hibernate-resume-ux.md).
- **Quick-connect** — `POST /api/connect` creates sessions in KV; SPA serves the connect form at `/app/connect`. The `ushell` demo runs inside the Durable Object. A KV record alone cannot start an operating system shell.

## Presence and finished tunnels

On `POST /api/connect`, set `presence` to `true` to let browsers see each
other and request an advisory turn. A turn never changes input permissions or
hijack leases. A waiting browser gets a private preview of its own keys. With
`keystroke_queue` set to `replay` instead of the default `display`, that browser
can send those keys through the normal input path when its turn starts.
`keystroke_replay_confirm` defaults to `true`. Set `auto_transfer_idle_s` to
zero to disable automatic handoff, or to a positive number of seconds to wait
for an idle owner (default 30). Only the owner gets a warning in the last ten
seconds. Session settings override `DECKMUX_KEYSTROKE_QUEUE`,
`DECKMUX_KEYSTROKE_REPLAY_CONFIRM` and `DECKMUX_AUTO_TRANSFER_IDLE_S`.

The Durable Object keeps advisory turns and queued keys in memory. If the
object is evicted, those turns and keys are lost. Each tab loses its queued
keys on disconnect. A tunnel's screen clears when its agent disconnects.
The finished tunnel expires after `SESSION_RETENTION_S` seconds (default
86400, allowed range 1 through 2147483647). Reconnecting cancels expiry.

## Auth modes

Set `AUTH_MODE` in `wrangler.toml` or `.dev.vars`. `jwt` is the **only**
supported value — the worker is always internet-facing, so any other mode
(`dev`/`none` are removed) raises a `ValueError` at config load.

| Mode | Behavior |
|---|---|
| `jwt` | Validates CF Access JWT; role from claim or `JWT_DEFAULT_ROLE`. CF Access service-token JWTs (with a `common_name` claim and no human `email` claim) are accepted, but are only granted the admin role when `JWT_SERVICE_TOKEN_ADMIN=1` is set (defaults off); otherwise they get their roles from the normal claim/scope/default-role path. |

Somebody has to be an admin. `JWT_ADMIN_EMAILS` lists their addresses; set it with
`wrangler secret put`. See
[Somebody has to be an admin](../../docs/cloudflare-security.md#operator-action--somebody-has-to-be-an-admin).

A session belongs to the tenant of whoever makes it. The tenant is the claim that
`JWT_TENANT_CLAIM` names (`tenant_id` by default); whoever has none and is an admin
administers the whole deployment. Cloudflare Access puts what an identity provider
says below `custom`, so the names that `JWT_TENANT_CLAIM`, `JWT_ROLES_CLAIM`,
`JWT_SCOPES_CLAIM` and `JWT_ADMIN_SESSION_SCOPE_CLAIM` have may be paths:
`custom.tenant_id`. See
[Sessions belong to a tenant](../../docs/cloudflare-security.md#sessions-belong-to-a-tenant).

`WORKER_BEARER_TOKEN` is also required and must clear a 32-character /
non-placeholder entropy floor.

The worker verifies `RS256` only, with the keys it fetches from `JWT_JWKS_URL`.
Any other `JWT_ALGORITHMS`, and a `JWT_PUBLIC_KEY_PEM` without that URL, also
raise a `ValueError` at config load.

## Current gaps

Every *intentional* difference from the FastAPI backend — auth modes, capability
refusals, the `/api/health` payload, hibernation, the tunnel transport — is
tabulated with its reason and its pinning test in
[`docs/cloudflare-divergence-matrix.md`](../../docs/cloudflare-divergence-matrix.md).
Changing edge-runtime behavior means updating that table and its edge tests in
the same commit. The gaps below are the ones that are not yet settled either way:

- The quick-connect form creates sessions in KV but the CF worker cannot run
  shell/SSH/telnet connectors itself — a worker process must bridge in via WS.
- The hijack REST surface is intended to match the FastAPI contract, but there
  are still backend-parity gaps; treat the [protocol matrix](../../docs/protocol-matrix.md) as the target
  contract, not a guarantee that every edge case is identical today. Cells in
  that matrix use the labels defined in
  [`docs/parity-labels.md`](../../docs/parity-labels.md).

## Local development

For a local health check, create a private `.dev.vars` in the Cloudflare package
directory with separate disposable values for `WORKER_BEARER_TOKEN` and
`WEBHOOK_SECRET_KEY`. Use your own JWT issuer, audience and JWKS URL for login.
Keep this file out of version control.

From the repository root with Python 3.11+, uv, Node.js 26+ and npm 10+, run

```bash
uv sync --frozen --group dev
npm ci
npm run build:frontend
uv run --frozen bash .ci/vendor_cf_worker.sh
cd packages/provide-uterm-cloudflare
npx wrangler dev
```

Check `http://127.0.0.1:8788/api/health` when using the configured local port.

### Docker alternative

The image builds the frontend and Python vendor tree at build time. Run these
commands from the repository root to mount the local bindings at startup.

```bash
docker build -f docker/Dockerfile.cf -t provide-uterm-cf .
docker run --rm -p 127.0.0.1:27788:27788 \
  -v "$PWD/packages/provide-uterm-cloudflare/.dev.vars:/app/packages/provide-uterm-cloudflare/.dev.vars:ro" \
  provide-uterm-cf
```

Once Wrangler is ready, run `curl --fail http://127.0.0.1:27788/api/health`.

## Tests

From the repository root, run the Worker tests separately from the network suite.

```bash
uv run --frozen pytest packages/provide-uterm-cloudflare/tests -m 'not e2e'
```

For the local end-to-end suite, complete the build above and provide a valid
`CF_E2E_JWT` for the lab through your environment. The fixture starts its
own local Worker. Tests requiring authentication can skip without the JWT.

```bash
uv run --frozen pytest packages/provide-uterm-cloudflare/tests -m e2e
```

## Related

- Main package: [uterm](../../README.md)
- [Terraform for KV provisioning](terraform/)
