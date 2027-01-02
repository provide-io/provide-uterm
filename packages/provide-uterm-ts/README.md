<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# provide-uterm-ts

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

The TypeScript runtime includes a [hosted Node server](#the-server), the
`uterm-ts` CLI, client libraries and a [Cloudflare Worker](#the-cloudflare-worker).
The Node server is one of five `served` backends alongside Python, Go, C#
and Rust. This workspace uses Node.js 26+ and TypeScript 7.

Label vocabulary (`served`, `unserved`, `unsupported`, `partial`, `N/A`):
[`docs/parity-labels.md`](../../docs/parity-labels.md).

It is distinct from the two browser packages:

| Package | Scope |
|---|---|
| [provide-uterm-frontend](../provide-uterm-frontend/README.md) | Browser widgets (lit + xterm.js), shipped to the SPA |
| [provide-uterm-app](../provide-uterm-app/) | Browser SPA shell (React) |
| **`provide-uterm-ts`** | **Runtime port: libraries, client, the server `uterm-ts server`, and a Cloudflare Worker** |

## The server

From the repository root, install the workspace dependencies and replace
`FILE` with the path to a [server configuration](../../scripts/uterm-server.example.toml).

```bash
npm ci
node packages/provide-uterm-ts/bin/uterm-ts.mjs server --config FILE
```

`--host` and `--port` override the configuration. Port 0 selects a free port.
The server prints its address to stderr. In `dev_token` mode it also prints
the token file location (`~/.cache/uterm/dev_token` or `UTERM_DEV_TOKEN_PATH`).
Stop the process with SIGINT or SIGTERM. Reserve `UTERM_TEST_MODE=1` for
isolated browser tests because it grants admin access to every WebSocket.

For the browser UI, [build the frontend](../provide-uterm-frontend/README.md#build-and-test)
and pass its output directory with `--frontend-dir`. See the
[route reference](../../docs/protocol/typescript.md#typescript-runtime-status)
for the complete HTTP and WebSocket surface.

It serves:

- the terminals: `WS /ws/worker/{id}/term` and `WS /ws/browser/{id}/term`;
- the sessions: list, create, read, update and delete under `/api/sessions`,
  and `connect`, `disconnect`, `restart`, `mode`, `clear`, `analyze` and
  `annotate` of each, with those the configuration names and `auto_start`;
- what a session shows: `snapshot`, `events`, `events/watch`, `events/stream`,
  `recording`, `recording/entries` and `recording/download`;
- the [hijack lease](src/server/hijack-routes.ts) under `/worker/{id}/hijack`,
  with events and REST rate limits for acquire, send and step, and
  `/worker/{id}/input_mode` and `/worker/{id}/disconnect_worker`;
- `POST /api/sessions/{id}/viewers/revoke` and the held commands under
  `/api/approvals`;
- the API keys, under `/api/keys`;
- quick connect with `POST /api/connect`, and tunnels: `POST /api/tunnels` with
  the links to share one by, new ones and none any more under
  `/api/tunnels/{id}/tokens`, and `/s/{id}`, where a link is exchanged for a
  cookie, and `/tunnel/{id}`, where the program that shares a terminal or a web
  server connects;
- the counters under `/api/metrics` and `/api/metrics/prometheus`, and
  `/api/security-posture`;
- fan-out: the groups under `/api/fanout/groups` and what is sent to them, over
  HTTP and with `fanout_send` on a browser's socket;
- DeckMux presence: who is in a session, what they look at and who drives;
- webhooks under `/api/sessions/{id}/webhooks`: the events of a session, signed
  and sent to an endpoint, for as long as the session exists;
- connection profiles under `/api/profiles`, and a session from one of them;
- graphical targets under `/api/graphical-targets`, and through the lease of a
  session a console of theirs, reached as RFB or through a litevirt host: its
  screen and input under `gui/`, and the console itself for a browser on
  `gui/vnc`;
- the web interface below `ui.app_path`, for whoever the server knows, and the
  built frontend's files below `ui.assets_path`, for anybody, from the directory
  `--frontend-dir` names;
- with `[[auth.gateways]]`, people who log in with `ssh` through such a gateway,
  and their keys under `/api/ssh-keys` and on the page `/app/ssh-keys`;
- `/api/health`, `/healthz` and `/readyz`.

It knows its callers by every `auth.mode` of the reference: tokens it issued
itself, JWTs verified with a key or a key set (Cloudflare Access included),
identity headers of a trusted proxy, API keys, or an identity provider's webhook.
What they may do its own rules decide, or the policy engine of
`governance.authz_webhook_url`.

With `audit.chain_enabled` it writes down who did what in `audit.chain_file`, each
record chained to the one before, and checks that file at every start.

With `control_plane.backend = "sqlite"` it keeps its resume tokens and how far that
audit chain goes in the database of `control_plane.database_url`, so that it notices
if the last records were cut off while it was not running. With the default,
`memory`, neither is there after a restart. The rest of its state never is, but for
the recordings, the audit log, the connection profiles and what the next paragraph
says of captured logins; `GET /api/durability/capabilities` says so.

With `pam.notify_socket` it listens for the logins that `pam_uterm.so` tells of. In
`pam.mode = "capture"` each becomes a session that shows the login's own terminal,
also one that began while the server was down. With
`session_persistence.persist_capture` such a session is there again after a restart,
for as long as its login runs, and with `session_persistence.previous_keep_days` its
last screen can be read under `/api/previous-sessions` when it has ended. With
`pam.relay_url` logins and their terminals are passed on to another server, whose
`/api/pam-events` takes them. The runtime does not say which user is at the other
end of a Unix socket. So `pam.require_peer_uids` is refused, the permissions of the
sockets are what keeps others out, and a capture library cannot name a socket of its
own for keystrokes: `connector_config.stdin_socket_path` names it. A shell beside a
login (`pam.auto_session`) is only for the server's own account.

A session runs on the `shell`, `telnet`, `ssh`, `websocket`, `pty` or `ushell`
connector, and reaches only the hosts the egress rules of `[security]` allow.
`ushell` is for admins alone; its `render` reads PNG, APNG, GIF, JPEG, WebP, BMP and
TIFF, but no CMYK, YCbCr or Lab colours, no JPEG inside a TIFF and no fax. The `pty`
connector starts programs as the server's own user: another account, a PAM
sign-in and the capture library are refused. Only an admin of the whole server, who is
of no tenant, says what a `pty` or `pty_capture` session runs; others may watch it,
type into it and share it as they may any session. Whoever may type into a `pty`
session runs what they like on the server's machine, as the server's own user: give
it only to people who may do that.

Local terminals, of the `pty` connector and of `uterm-ts share`, come from
`node-pty`, which has ready builds for macOS, Windows and Linux with glibc. No
install script has to run for them. Elsewhere, on Alpine for one, it has to be
compiled with `npm rebuild node-pty`.

### The manager

`uterm-ts manager [--host HOST] [--port PORT] [--log-level LEVEL]` starts agents, watches them,
starts them again and ends them, and serves the REST API, the WebSockets and the
environment variables of the reference's `uterm-manager`. By itself it knows no
kind of worker, so it only watches the agents that register with it. Whoever has
workers builds it instead with `createManagerApp` and `serveManager` of
`provide-uterm-ts/manager`, which take them, the settings and the hooks; the
manager's MCP tools are there as `callManagerTool`.

The standalone manager takes trace, debug, info, warn, error and critical.
It also accepts warning and fatal. Omit the flag for the provide-telemetry
level. The listening address remains visible at every level. Embedded managers
keep their host settings. Unknown options are errors.

### The other commands

`uterm-ts --help` lists them, and `uterm-ts COMMAND --help` says what one takes.

`uterm-ts proxy HOST PORT` puts a telnet host in a browser, and
`uterm-ts listen WS_URL` a terminal of a server within reach of telnet clients.
`listen` differs from the reference
in two ways: what a client types while it is being asked for its terminal is
kept; and connections, idle sessions and writes have limits.

`uterm-ts gateway init DIR` and `uterm-ts gateway run` let people open sessions
with a plain `ssh`, by public key alone, and `uterm-ts ssh-key` registers the
keys, as [`docs/decisions/ard-ssh-gateway-login.md`](../../docs/decisions/ard-ssh-gateway-login.md)
says. The gateway stands before any server of that contract, and this server
behind any gateway. It takes from a key in hardware only what was signed with a
touch. Its SSH library knows no key exchange that withstands a quantum computer:
`ssh` of OpenSSH 10.1 and later warns of that.

`uterm-ts share`, `uterm-ts tunnel PORT` and `uterm-ts inspect PORT` go through a
tunnel server named with `--server`: a terminal of its own for a program or,
with `--attach`, this one; a local TCP port, for one connection at a time; and a
reverse proxy whose HTTP traffic is seen, and with `--intercept` held, by whoever
has the link. They differ from the reference in this: Ctrl-C ends `share --attach`,
where the reference shows it to the viewers like any other key; each says when the
server ends the tunnel, and ends with it; and what a program cannot run, or a port
somebody has, is noticed before there is a tunnel.

`uterm-ts watch TUNNEL` shows the HTTP traffic of a tunnel in a terminal, given
its ID and `--server`, or a link to it. A link may be anybody's, so unless it is
of this machine the user's own token goes to its server only with `--server`,
`--token` or `--token-file`. The latest 5,000 requests are kept, and at most
64 MiB of them. Set `--max-message-bytes N` to limit each complete incoming
WebSocket message to 1 through 16,777,216 bytes. The default is 1,048,576.
The last options argument of `connectTunnelSocket` and `InlineWebSocketClient`
accepts `{ maxMessageBytes: N }` with the same bounds. A tunnel header counts
toward this limit. With a custom inline socket, close it after a size error
and start a fresh client.

`uterm-ts audit verify PATH` checks an audit log against its hash chain, and with
`--expected-seq` and `--expected-hash` that it ends where it should.

### In a container

`docker/Dockerfile.typescript` makes an image of the server with the web
interface; [`docker/README.md`](../../docker/README.md) says how to run it.

### Adding to the server

Each part is a `ServerFeature` in a file of its own, with its routes, its
WebSockets and its background work, and one line in
[`src/server/features.ts`](src/server/features.ts). A route that no feature
lists is a 404, and `route-access.test.ts` fails until a new one is listed there
too. A setting has a row in `setting-support-table.ts`, which says "applied"
only with a probe in `setting-applied.test.ts` that shows it. Work on a clock
goes through `every()` of `background.ts`, and a connector is made in
`src/server/connect`.

### Settings

The configuration document is the one every backend reads, and
[`src/server/setting-support-table.ts`](src/server/setting-support-table.ts)
says of each setting in it what this server does:

- **applied**: it acts on the setting;
- **refused**: ignoring the setting would leave a protection off or lose data,
  so the server does not start when it is set to anything but its default;
- **warned**: ignoring it is harmless, and the server logs
  `setting_without_effect` with its name.

A name the schema does not define stops the server too. This setting is
refused:

| Setting | Because the server |
|---|---|
| `pam.require_peer_uids` | cannot tell which user is at the other end of a Unix socket |

It starts only with the `[auth]` settings the reference starts with, and says why
in the same words: a shared secret, for instance, may not be blank or a public
key, nor, where others can reach the server, a placeholder or shorter than 32
characters.

It starts from the example configurations of the repository,
`scripts/uterm-server*.example.toml`.

## The Cloudflare Worker

The [TypeScript Worker](src/cloudflare/entry.ts) in [wrangler.toml](wrangler.toml)
uses one Durable Object per session. It shares the wire format, bindings
and storage tables with the [Python Worker](../provide-uterm-cloudflare/README.md).
Review the [Worker differences](../../docs/cloudflare-divergence-matrix.md#the-typescript-worker)
before changing deployments.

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

A session belongs to the tenant of whoever made it. The tenant is the claim of
their token that `JWT_TENANT_CLAIM` names, `tenant_id` unless it is set. Others
at most watch a session while it is public. An admin without a tenant administers
the whole deployment. See
[Sessions belong to a tenant](../../docs/cloudflare-security.md#sessions-belong-to-a-tenant).

Who is an admin is in the role of their token, or in the secret `JWT_ADMIN_EMAILS`,
which lists the addresses of admins. A token may confine that to one session, by the
claim that `JWT_ADMIN_SESSION_SCOPE_CLAIM` names, `admin_session_scope` unless it is
set. It, `JWT_TENANT_CLAIM`, `JWT_ROLES_CLAIM` and `JWT_SCOPES_CLAIM` may be the path
to a claim below others, as `custom.roles`. See
[Somebody has to be an admin](../../docs/cloudflare-security.md#operator-action--somebody-has-to-be-an-admin).

A session with the `ushell` connector is a small command shell in its object,
for those admins alone: `sessions`, `kv`, `storage`, `env`, `fetch`, `render`,
`cast`. It evaluates no code and shows no secret. As a Worker has 128 MB, a
picture or a recording may be of 8 MiB, and a picture of 2,097,152 pixels a
frame. It runs as long as somebody is connected, and what it shows is recorded
like the output of a worker.

To deploy it:

1. `npm run build:frontend` in the root of the repository, which writes the
   pages that it serves.
2. Copy `wrangler.toml` beside itself, keep the copy out of version control, and
   fill in every `REPLACE_ME` in it. To take over a deployment, use its
   `name` and the id of its `SESSION_REGISTRY`.
3. `npx wrangler secret put WORKER_BEARER_TOKEN --config FILE`, and the same for
   `WEBHOOK_SECRET_KEY`.
4. `npx wrangler deploy --config FILE`.

`make typescript-worker` in the root plays it in a workerd of this machine,
where nothing is deployed: its own scenarios (`npm run test:workerd`), the shared
session-lifecycle contract, and the end-to-end tests of the Python Worker.

## Compatibility contract

This guide describes the current checkout. For a released build, check its tag.
Compare [access controls and VNC](../../docs/security-language-parity.md)
and [live conformance](../../conformance/live/README.md) across runtimes.

The runtime, Worker and browser workspaces use `@provide-io/telemetry` 0.13.0.
Embedding applications configure the SDK. See [telemetry behavior](../../docs/roadmap/typescript-port-roadmap.md#telemetry)
for command-line output, diagnostics and request context.

The Python packages remain the reference implementation. Every module that
touches a wire format or an observable text transformation is proven against
CPython with a **differential corpus**: a `testdata/gen_*_golden.py` script
runs the Python code (via `uv run` at the repository root) over a
deterministic corpus of inputs and records the outputs. The corpus is
committed so CI re-verifies parity without a Python toolchain, and the
TypeScript tests must match it byte-for-byte.

Regenerate a corpus after a reference-implementation change:

```bash
uv run python packages/provide-uterm-ts/testdata/gen_colors_golden.py
```

Parity-label definitions: [`docs/parity-labels.md`](../../docs/parity-labels.md).

| Module | Parity evidence |
|---|---|
| `colors` | 894-record CPython corpus (RGB quantisation, SGR rewriting, text + latin-1 byte paths) |
| `defaults` | Constant-for-constant assertion against `TerminalDefaults` |
| `pycompat` | CPython `round()` tie-breaking table |
| `server` | 17 probes recorded off the **running** reference FastAPI server on an ephemeral port, in `dev_token` mode, with the default configuration — status, body and headers, masked only where the live scenarios declare a field volatile |
| `server` (leases) | a 29-probe *sequence* recorded in order off the same running reference with its session's worker attached: the session snapshot, the input mode, and the whole hijack lease lifecycle with every way of being refused one. A sequence rather than a set because each answer depends on the ones before it, and a later probe quotes an earlier one's hijack id |
| `serverauth` | 45 token vectors driven through the reference's own JWT path (every way a token can be right and every way it can be wrong), the bearer-header grammar, and what `setup_dev_idp` mints |
| `server` (RBAC) | The whole `LocalAuthorizationProvider` decision table: what each role grants, how scopes narrow it, and who may read a session of each visibility |

## Development

Run from the repository root with Node.js 26+ and npm 10+.

```bash
npm ci
npm run test:ts            # vitest
npm run test:ts:coverage   # vitest + 100% line/branch/function gate
npm run typecheck:ts       # tsc 7, strict
npm run build --workspace=packages/provide-uterm-ts  # emit dist/
npm run lint:ts            # biome
```

### Test-driven development

Every module in this port is written test-first:

1. **RED** — generate the golden corpus from CPython, write the test file
   against the module's intended public API, and add a stub module whose
   functions throw. Run the suite and confirm *every* new test fails on
   behaviour rather than on a missing import.
2. **GREEN** — implement until the suite passes.
3. **REFACTOR** — clean up with the suite staying green.

Expected values are never hand-guessed. Anything not covered by a generated
corpus is taken from a recorded `uv run python -c ...` invocation and the
source is noted in a comment beside the assertion.

### Live conformance driver

`src/conformance/` is this port's driver for the cross-language live harness
(`conformance/live/PROTOCOL.md`). Node strips the types, so it runs from
source. The harness runs both roles with disposable test credentials:

```bash
node packages/provide-uterm-ts/bin/uterm-conformance.mjs serve --auth dev_token
node packages/provide-uterm-ts/bin/uterm-conformance.mjs \
  client --base-url URL --token TOKEN --scenario FILE
```

The **client** role writes one line of JSON matching
`conformance/live/schema/result.schema.json` and evaluates nothing: every
expectation is the harness's to judge. It goes through the real
`HijackClient`, with a `fetch`-backed transport underneath it that records the
status code the library drops — so a 401, a 403 and a 404 stay three different
observations.

The **server** role starts [the Node server](src/server/) on an ephemeral
port, announces its base URL and a token, and serves until stdin closes
or the process receives a signal. The token is minted by the `dev_token`
stub identity provider and verified by the ordinary `jwt` path, so a forged
one is refused by exactly the code a production deployment runs.

The server announces `hijack.rest`, `hijack.ws`, `sessions.rest`, `http.raw`,
`auth.dev_token`, `status.observed` and `fanout.rest.strict`.

Run the matrix from the repository root:

```bash
PYTHONPATH=conformance/live uv run python conformance/live/harness \
  --servers python typescript --clients python typescript
```

Like `src/react`, it is kept off the default entry: it reads files and writes to
standard output, and `provide-uterm-ts/conformance` reaches it by name.

### Conventions

- 100% line, branch and function coverage is enforced by
  `vitest.config.ts`. Barrels (`index.ts`) and `src/testing/` are excluded as
  pure re-exports and test scaffolding.
- ESM with explicit `.ts` import specifiers, rewritten to `.js` on build.
- `src/pycompat/` holds CPython semantic shims (rounding, and later string
  and encoding behaviour) so the same reference semantics are not
  re-derived per module.
- Biome disables `noControlCharactersInRegex` for this package: ANSI escape
  parsing needs literal `\x1b` in patterns.
- New files carry the SPDX header block.
