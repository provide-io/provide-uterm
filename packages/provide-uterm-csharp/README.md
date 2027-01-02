<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# provide-uterm-csharp

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

C# port of the uterm terminal session platform, wire-compatible with
the Python reference and aligned with the Go port's package map. The library
and command-line tools target **.NET 10**. For development, install the .NET 10
and .NET 11 SDKs side by side. Only the test project targets .NET 11 because
its loopback SSH fixture uses FxSsh 1.5.0.

## Terminal images

`ushell render` accepts PNG, APNG, GIF, JPEG and WebP, including animated
WebP. The .NET package uses SkiaSharp for JPEG and WebP. Blending overlapping
WebP frames can differ from the Python reference by two levels per channel.
BMP and TIFF return format-specific errors. Decoding is bounded to 16 MiB of
input, 16,777,216 pixels per frame, 2,000 frames and 64 Mi characters of ANSI
output. The total source and scaled pixel budgets are each 268,435,456.

## Compatibility contract

This guide describes the current checkout. For a released build, check its tag.
Compare [access controls and VNC](../../docs/security-language-parity.md)
and [live conformance](../../conformance/live/README.md) across runtimes.

Python remains the behavioral oracle. Wire formats and observable text
transforms are proven with differential corpora (same goldens as Go under
`tests/Provide.Uterm.Tests/testdata/`).

C# is one of the five served server backends (Python, Go, C#, Rust, Cloudflare).
Parity-label definitions — `served`, `unserved`, `unsupported`, `partial`,
`N/A` — are in [`docs/parity-labels.md`](../../docs/parity-labels.md).

| Area | Parity evidence |
|---|---|
| `ControlChannel` | DLE/STX encode/decode, DLE escaping, incremental feed |
| `CtrlMsg` | Control-message builders and canonical JSON (CPython-exact) |
| `Frames` | Frame types + builders |
| `Vt` / `Emulator` | pyte-compatible screen/stream |
| `Hub` / `Server` | Lease, presence, REST health/sessions, WS host |

### Telemetry

The C# projects use the core `Provide.Telemetry` package. Server spans and
request durations in seconds share the HTTP method, route template, status
and error type. HTTP logs use the same route template. Unmatched requests
use a fixed label. With context consent, the SDK accepts a single valid lowercase W3C
`traceparent` (version 00) for the request. Telemetry omits raw paths, query
strings, baggage, trace state, request bodies and exception messages.
The host controls sampling and consent. Local records go to standard error.

The server sends known diagnostic categories and selected fields such as
HTTP status, limit type and lease type to the SDK. It omits worker and
session identifiers, addresses and file paths from these diagnostics.
Audit records and application callbacks retain their own field contracts.

### WebSocket keepalive on .NET

The server, manager, proxy, and outbound clients default to a 20-second
ping interval and a 20-second reply timeout. If the peer fails to return a pong,
.NET aborts the WebSocket before the application can send a close frame.
`WebSocketTransport` reports `1011` and `keepalive ping timeout` locally.
The peer can see EOF or a connection reset and receives no close code.
[WebSocketTransportLivenessTests](tests/Provide.Uterm.Tests/Server/WebSocketTransportLivenessTests.cs)
checks both sides of this platform limitation.

### Local terminal accounts

On Linux and macOS, a server administrator can host a `pty` session with an
absolute `command`, a list of `args`, and optional `env`, `cols`, and `rows`.
Programs use the server account with a restricted environment by default.
On Linux, a server already running as root can select a non-root account
by `username`, `run_as` (name, UID, or UID:GID) or `run_as_uid` and optional
`run_as_gid`. This requires libc spawn actions for changing directory and
closing inherited descriptors, and a root-owned `/usr/bin/setpriv`.
The helper starts in `/`, sets the new groups, and prevents further privilege
gain. Only `TERM`, `LANG`, `TZ` and `COLORTERM` overrides are accepted when
switching accounts. PAM password sign-in and capture library injection are
refused.

## Package map (mirrors Go)

Portable surfaces live as namespaces under `src/Provide.Uterm/`:

`ControlChannel`, `CtrlMsg`, `Frames`, `Defaults`, `Ansi`, `Colors`, `Screen`,
`Vt`, `Emulator`, `DeckMux`, `Client`, `TermSession`, `Transports`, `Session`,
`Hub`, `Server`, `ServerAuth`, `ServerConfig`, `Connectors`, `Gateway`,
`Tunnel`, `TunnelClient`, `Fanout`, `Manager`, `Pty`, `Recording`,
`Replay`, `Redaction`, `Sanitizer`, `Filters`, `Channels`, `Shell`,
`Detection`, `Annotation`, `Render`, `Bridge`, `ControlPlane`, `SshLogin`, `Cli`, …

Binaries:

| Binary | Project |
|---|---|
| `uterm` | `cmd/Uterm` |
| `uterm-manager` | `cmd/Uterm.Manager` |

> **MCP** support is partial. The hosted server exposes six lease tools over
> the authenticated `/mcp` WebSocket for operators and admins. These are
> `hijack_begin`, `hijack_heartbeat`, `hijack_read`, `hijack_send`, `hijack_step`
> and `hijack_release`. The C# port has no standalone `uterm-mcp` program.

CLI subcommands (real, not stubs): `proxy`, `listen`, `share`, `tunnel`,
`inspect`, `watch`, `audit`, `server`, `gateway`, `ssh-key`.

The command line is that of the Python reference: `uterm COMMAND --help` lists
what each command takes.

- `uterm listen WS_URL` — local telnet → remote terminal WebSocket (uwarp-compatible)
- `uterm proxy HOST PORT` — local browser WS → remote telnet (wire parity with
  Python `WsTerminalProxy`; **not** the FastAPI `mount_terminal_ui` embed helper);
  `--frontend-dir` names a built frontend to serve the terminal page from. It takes
  no SSH credentials, so `--transport ssh` is refused
- `uterm share`, `tunnel`, `inspect` and `watch` need `--server URL`, or a link of
  that server for `watch`. `share` and `watch` run on Linux and macOS only
- `uterm gateway init DIR` and `uterm gateway run` let people open sessions with a
  plain `ssh`, by public key alone, and `uterm ssh-key` registers the keys, as
  [`docs/decisions/ard-ssh-gateway-login.md`](../../docs/decisions/ard-ssh-gateway-login.md) says. The
  keys are exchanged over P-384 or P-256: there is no Curve25519, and nothing that
  withstands a quantum computer, of which `ssh` of OpenSSH 10.1 and later warns.
  The only cipher is `aes256-gcm@openssh.com`. The SSH library has no strict key
  exchange, and that cipher needs none: it checks every packet together with a
  count of its own. This leaves out OpenSSH before 6.2, PuTTY before 0.78 and
  Paramiko before 3.5, which do not have it

> **Terminal UI proxy embed** (`mount_terminal_ui` / library-mounted
> `WsTerminalProxy` router) is **Python FastAPI only** (permanent de-scope).
> C# operators use `uterm proxy` for the same browser WS → upstream path.

## Sessions

The server runs sessions of the types `shell`, `ushell`, `pty`, `pty_capture`, `telnet`, `ssh` and
`websocket`. A session that cannot reach its other side tries again, up to five
seconds apart; one whose other side has ended, or refuses it for good, stops and
says why in `last_error`. An `ssh` session trusts the host keys of the
`known_hosts` file it names, and refuses a key that is marked `@revoked` there.

On Unix, `pty_capture` receives framed output and terminal sizes from local
producers on an absolute `socket_path` in a trusted directory. The socket mode
defaults to 0600 and also accepts 0660. Input requires a `stdin_socket_path`
or, on Linux, an announcement from the capture login or its descendants.
Producer disconnects leave the terminal available for reconnection.

The `[pam]` section accepts an absolute `notify_socket` on Unix. Its mode is
0600. Set `require_peer_uids` to restrict callers by kernel credentials.
An empty list rejects all peers. With `mode = "capture"`, a login can open a
capture socket directly under `capture_socket_dir` or, by default, beside
the notification socket. Use a directory owned by root or the service
account, without world write access. Logout removes that login's session.

On Linux, the server also adopts root-owned login records on startup and
checks process start times to retire sessions after exit or PID reuse.
`capture_owner` accepts `pam_user`, `none` or `hook`. For `hook`, set
`capture_owner_hook_url` and `capture_owner_hook_secret`. The signed request
includes SSH key fingerprints. Only a signed reply with the same nonce can
set the owner or restrict visibility to private. A failed request leaves
the capture ownerless with operator visibility.

For restart recovery set `session_persistence.persist_capture` and supply
an absolute, private `session_persistence.state_dir`. Linux restores the
screen when the login still has the recorded process start time and the
socket is still confined. With `previous_keep_days` above zero, the last
screen and up to `previous_scrollback_lines` are available as a previous
session after logout. Treat these files as sensitive terminal recordings.

The server accepts inbound relay events on `POST /api/pam-events`.
Set both `pam.relay_url` and `pam.relay_token` to forward notifications
and create a terminal tunnel for each new session. Captures are read-only
over the tunnel. Use HTTPS for the relay and WSS for the tunnel endpoint.
With `pam.auto_session` enabled, a notification without a captured terminal
can start `pam.auto_session_command` (default `/bin/bash`) as the login user
under the Linux restrictions above. Keep the notification socket private
and restrict `require_peer_uids` to trusted PAM senders.

### LiteVirt consoles

Both GUI attach and the browser VNC relay support `protocol = "litevirt"`.
Set the target address to the gRPC host and port and `vm_name` to the
machine. The client uses system TLS trust and dials only addresses approved
by the connector egress guard. Plaintext requires `config.insecure_no_tls = true`
and every resolved address must be loopback.

## Settings

`join_screen_timeout` applies when a browser waits five seconds for a worker
to send its current screen. The default `keep` continues waiting. Choose
`retry` to ask once more or `warn` to notify only the browsers still waiting.
A shared terminal tunnel keeps the latest 32,768 Unicode characters in
memory until it disconnects or another worker replaces it.

The configuration document is the one every backend reads, and
[`ServerConfig/SettingTable.cs`](src/Provide.Uterm/ServerConfig/SettingTable.cs)
says of each setting in it what this server does:

- **applied**: it acts on the setting;
- **refused**: ignoring the setting would leave a protection off or lose data, so
  the server does not start when it is set to anything but its default. Those are
  `auth.delegate_roles` off,
  the recording store `webhook`,
  `recording.screen_interval_s`,
  the registry, behavioral audit and telemetry webhooks and
  `external_connectors` of `governance`,
  and `session_idle_timeout_s`;
- **warned**: ignoring it is harmless, and the server logs `setting_without_effect`
  with its name.

A name that the schema does not define and a value of the wrong type stop the
server too. A setting that is new in the schema fails a test until the table says
what becomes of it.

## Build & run

```bash
cd packages/provide-uterm-csharp
make build-binaries
./bin/uterm --help
./bin/uterm-manager --help
./bin/uterm server --host 127.0.0.1 --port 27780
```

Check `http://127.0.0.1:27780/api/health` in another terminal and stop the
server with Ctrl+C. For a standalone `uterm-mcp` process, use the
[Python client](../provide-uterm-client/README.md), [Go binaries](../provide-uterm-go/README.md)
or [Rust crate](../provide-uterm-rust/README.md).

Use `uterm-manager --log-level warn` to filter standalone manager diagnostics.
Levels are trace, debug, info, warn, error and critical. Warning and fatal are
aliases. Without the flag the SDK sets the threshold. Embedded managers keep
the application’s telemetry settings.

## Quality gate

```bash
make quality-gate
```

Coverage excludes only pure Unicode/charset lookup tables (data-only),
generated code and the native Unix PTY P/Invoke (`Pty/PtyTransport`,
`Pty/NativeUnixPty`, whose remaining arms are libc failure returns) — see
`ci/coverage_gate.py`. Everything else, including the live telnet/SSH/WebSocket
transports, gateways and RFB client, is measured and covered by
loopback tests. The gate floor is `COVER_THRESHOLD=100.0` on Linux. The Windows
job passes its own lower floor because the Unix-only lines in the denominator
cannot run there (see `csharp-quality-windows` in `.github/workflows/ci.yml`).

## Mutation testing

```bash
make mutation-gate   # NOT part of quality-gate — see below
```

Two stages: a small hand-rolled `&&`/`||` flipper (`ci/mutation_gate.py`, its
own perimeter) and real Roslyn-level mutation testing via
[Stryker.NET](https://stryker-mutator.io/docs/stryker-net/) (`ci/stryker_gate.py`,
installed as a local tool — see `.config/dotnet-tools.json`). Stryker's
perimeter (`tests/Provide.Uterm.Tests/stryker-config.json`) covers the egress
CIDR classifier, the connector and webhook egress guards, the webhook
registry/delivery loop (retry ladder, HMAC signing, auto-unregister), and the
TOML config binder — security-critical and wire-format-adjacent surfaces,
same philosophy as Python's `MUTATION_PATTERNS.md` and Go's
`mutation_equivalents.toml`. Genuinely-equivalent survivors are documented in
`mutation_equivalents.toml` (the `[[stryker_equivalent]]` entries).

Not part of `quality-gate`: Stryker recompiles an instrumented copy of the
*entire* mutated project regardless of how narrow the `mutate` glob is (C#
compiles per-assembly, not per-file), so a full run pays a fixed ~10 minute
analysis/build cost before any perimeter-specific testing even starts —
~25-30 minutes wall clock in total. Go's gremlins gate is likewise kept
separate from its own quality gate for the same reason.

## Conformance

`spec/uterm-api.yaml` lists required integrator symbols. C# is registered as a
third language (PascalCase, same as Go) via `spec/_conformance_extractors.py`.
