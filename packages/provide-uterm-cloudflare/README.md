# provide-uterm-cloudflare

Cloudflare Workers companion package for [`provide-uterm`](../../README.md). Runs the provide-uterm control plane on Cloudflare Workers using Durable Objects, with a fleet-wide session registry backed by Workers KV.

## What it does

Each terminal session gets its own Durable Object (`SessionRuntime`). The DO arbitrates WebSocket traffic between the runtime worker connector and browser clients, stores hijack leases and snapshots in SQLite, and publishes events to all connected browsers. A fleet-wide session list is maintained in Workers KV.

## Installation

```bash
pip install provide-uterm-cloudflare
```

Or install from the monorepo with `uv`:

```bash
uv pip install -e packages/provide-uterm-cloudflare
```

### Deploy

The worker entrypoint is `src/worker_entry.py` (referenced by `main` in
`wrangler.toml`). It lives at the package `src/` root on purpose: wrangler bundles
the directory of the `main` file, so anchoring it there preserves the full
`provide/uterm/cloudflare/` tree in the bundle and the worker's qualified imports
resolve as-is.

The Pyodide runtime also needs a flat vendor tree of the pure-Python deps the
worker imports (`structlog`, `provide.telemetry`, and the `provide.uterm.*`
modules). `pywrangler sync` produces a layout the worker can't import, so build it
with the helper script, then deploy with `wrangler` directly (not `pywrangler
deploy`, which would re-sync and overwrite the tree). Both the frontend and the tree
come from the commit that is deployed, the frontend first. The pages load the files
that its manifest names; without a build they answer `503`:

```bash
npm ci && npm run build:frontend                      # build the pages' files
bash .ci/vendor_cf_worker.sh                          # build python_modules/
cd packages/provide-uterm-cloudflare
CLOUDFLARE_API_TOKEN=… npx wrangler deploy            # publish

# Required secrets (AUTH_MODE is jwt-only; the worker 500s without these):
npx wrangler secret put WORKER_BEARER_TOKEN           # >=32 high-entropy chars
npx wrangler secret put WEBHOOK_SECRET_KEY            # base64 AES-256 key

# Who is an admin; without one nobody has a shell:
npx wrangler secret put JWT_ADMIN_EMAILS              # their addresses, with commas between them
```

## Key features

- **Durable Object per session** — `SessionRuntime` DO holds all session state (leases, snapshots, event sequence) in SQLite.
- **Fleet-wide session registry** — `SESSION_REGISTRY` Workers KV namespace; `GET /api/sessions` returns all active sessions across the fleet. Whoever creates a session says there who may see it. A session that nobody described, or whose entry cannot be read, is an admin's only.
- **CF Access JWT auth** — validates Cloudflare Access JWTs via JWKS; `JWT_DEFAULT_ROLE` env var assigns a role when the JWT carries no role claim, and `JWT_ADMIN_EMAILS` says who is an admin by their address.
- **Hijack REST API** — `POST /hijack/{id}/acquire`, `POST /hijack/{id}/send`, `POST /hijack/{id}/release`, `GET /hijack/{id}/snapshot`.
- **WebSocket proxy** — three WS endpoints per session:
  - `/ws/worker/{worker_id}/term` — runtime worker protocol (JSON frames)
  - `/ws/browser/{worker_id}/term` — browser/operator protocol (JSON frames)
  - `/ws/raw/{worker_id}/term` — raw stream mode for `uterm listen`, the telnet gateway
- **Hibernation-safe** — uses CF WebSocket Hibernation API; state survives DO sleep/wake cycles.
- **WS session resumption** — browser reconnects reclaim their role and hijack ownership via one-time tokens stored in DO SQLite; see `docs/cf-do-architecture.md`.
- **Quick-connect** — `POST /api/connect` creates sessions in KV; SPA serves the connect form at `/app/connect`. Supports shell, websocket, and ushell connector types.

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
  are still backend-parity gaps; treat `docs/protocol-matrix.md` as the target
  contract, not a guarantee that every edge case is identical today. Cells in
  that matrix use the labels defined in
  [`docs/parity-labels.md`](../../docs/parity-labels.md).

## Local development

For a local health check, create a private `.dev.vars` in the Cloudflare package
directory with separate disposable values for `WORKER_BEARER_TOKEN` and
`WEBHOOK_SECRET_KEY`. Use your own JWT issuer, audience and JWKS URL for login.
Keep this file out of version control.

From the repository root, with the workspace dependencies installed, run

```bash
npm run build:frontend
uv run bash .ci/vendor_cf_worker.sh
cd packages/provide-uterm-cloudflare
npx wrangler dev
```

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

Unit tests (no network required):

```bash
uv run pytest tests/ -v
```

E2E tests against a local `wrangler dev` instance or the live worker:

```bash
E2E=1 uv run pytest -m e2e -v
REAL_CF=1 REAL_CF_URL=https://provide-uterm-cloudflare.neurotic.workers.dev uv run pytest -m e2e -v
```

## Related

- Main package: [`provide-uterm`](../../README.md)
- Terraform for KV provisioning: `terraform/`
