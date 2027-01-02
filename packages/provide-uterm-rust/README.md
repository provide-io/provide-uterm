<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# provide-uterm

The Rust port of [provide-uterm](https://github.com/provide-io/provide-uterm), a
platform that creates, transports, secures, shares, records and replays
terminal sessions. The crate holds the terminal emulator, the control-channel
codec, the session hub, the HTTP/WebSocket server, the clients, the gateways
and the command-line tools.

It speaks the same wire protocol as the Python reference implementation and
the Go, C# and TypeScript ports. The crate is `provide-uterm`, the library is
`provide_uterm`, and the source lives in
[`packages/provide-uterm-rust`](https://github.com/provide-io/provide-uterm/tree/main/packages/provide-uterm-rust).

## Install

To use this checkout from another Cargo project, point Cargo at the crate
directory. For example, with the checkout beside your project, run
`cargo add --path ../provide-uterm/packages/provide-uterm-rust` in your project.
Use `provide_uterm` in Rust imports.

For a published release, use the registry commands below.

```bash
cargo add provide-uterm       # the library
cargo install provide-uterm   # the binaries
```

The minimum supported Rust version is **1.89** (`rust-version` in
`Cargo.toml`). The crate declares no feature flags. The `pty` module, the
`pty` and `pty_capture` connectors and `uterm share` need Unix; only an admin of
the whole server sets up a session of those two, since they reach its machine. What is async runs on
[`tokio`](https://docs.rs/tokio), and JSON is
[`serde_json`](https://docs.rs/serde_json)'s: most programs need both beside
this crate.

## Logging and tracing

The library uses `provide-telemetry` for logging and W3C trace context. If your
application configures logging, add `provide-telemetry = "0.13"` to its
dependencies and call `provide_telemetry::logger::configure_logging` once at
startup. To direct logs to a writer owned by the application, use
`provide_telemetry::set_log_output`. Both settings apply to the process.

The HTTP server reads the caller’s trace context. For example, a session
webhook registered with a valid `traceparent` carries the trace and span IDs
into the background delivery task. The server omits invalid or all-zero IDs
from outbound trace headers.

## Examples

Three complete programs are in
[`examples/`](https://github.com/provide-io/provide-uterm/tree/main/packages/provide-uterm-rust/examples),
and `tests/examples.rs` runs them:

| `cargo run --example` | What it does |
|---|---|
| `client` | Takes over a session of a running server, types, reads the answer off the screen, hands it back |
| `embed_server` | Hosts the whole server in a program of yours, with the demonstration as its session |
| `custom_connector` | Adds a connector type: sessions whose upstream is your own code |

The shorter ones below are part of the crate's documentation, so
`cargo test --doc` compiles every one. It also runs those that need no server
of yours: all but the takeover and the worker bridge.

### Emulate a terminal and read the screen

```rust
use provide_uterm::emulator::{EmulatorOptions, Encoding, TerminalEmulator};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = TerminalEmulator::new(EmulatorOptions {
        encoding: Encoding::Utf8,
        ..EmulatorOptions::default()
    })?;
    terminal.process(b"\x1b[2J\x1b[H\x1b[31mlogin:\x1b[0m ");

    let snapshot = terminal.get_snapshot();
    assert!(snapshot.screen.starts_with("login:"));
    assert_eq!((snapshot.cols, snapshot.rows), (80, 25));
    Ok(())
}
```

### Mix control frames with terminal data

```rust
use provide_uterm::controlchannel::{
    encode_control_frame, encode_terminal_data, Chunk, Decoder, DecoderOptions,
};
use serde_json::{Map, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut resize = Map::new();
    resize.insert("type".to_owned(), Value::from("resize"));
    resize.insert("cols".to_owned(), Value::from(120));
    let stream = encode_terminal_data("ls\r\n") + &encode_control_frame(&resize);

    let mut decoder = Decoder::new(DecoderOptions::default());
    let chunks = decoder.feed(&stream)?;
    assert_eq!(
        chunks,
        [Chunk::Data("ls\r\n".to_owned()), Chunk::Control(resize)]
    );
    Ok(())
}
```

### Serve, and call the server

`ServerBuilder` assembles the server from its parts; the caller binds the
socket, here to an ephemeral port. `cli::HostedServer` is the whole of
`uterm server`: it adds the connectors, recordings and stores a configuration
asks for.

```rust
use std::sync::Arc;

use provide_uterm::client::HijackClient;
use provide_uterm::hub::new_real_clock;
use provide_uterm::server::{MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverauth::{validate_startup, DevIdpOptions};
use provide_uterm::serverconfig::{Secret, UtermServerConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut config = UtermServerConfig::default();
    config.auth.mode = "jwt".to_owned();
    // Read these from your secret store. An HMAC secret needs 32 characters.
    config.auth.jwt_public_key_pem = Some(Secret::new("k".repeat(40)));
    config.auth.worker_bearer_token = Some(Secret::new("w".repeat(40)));
    validate_startup(&mut config, &DevIdpOptions::default())?;

    let core = ServerCore::new(&config, new_real_clock(), |_hub| {})?;
    let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new())).build();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server.serve(listener, async move {
        let _ = stopped.await;
    }));

    let client = HijackClient::new(base_url)?;
    let health = client.health().await?;
    assert_eq!(health["ok"], true);

    let _ = stop.send(());
    serving.await?;
    Ok(())
}
```

Use `config.clone()` to copy server settings in memory. This preserves whether
the operator supplied `server.public_base_url`, which the SSH gateway requires.
`config.to_value()` exports the effective settings, including an inferred URL
and cleartext secrets. Reading that document back treats the URL as explicit.
Keep exports out of logs.

### Take over a session with the HTTP client

The session's `input_mode` has to be `hijack`: in `open` mode, the default,
everybody types and there is no lease to take.

```rust,no_run
use provide_uterm::client::{AcquireOptions, HijackClient, SendOptions};

async fn run(base_url: &str, token: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = HijackClient::builder(base_url)
        .bearer_token(token)
        .build()?;
    let lease = client
        .acquire("session-1", &AcquireOptions::default())
        .await?;
    let hijack_id = lease["hijack_id"].as_str().ok_or("no hijack id")?;

    client
        .send("session-1", hijack_id, "uptime\r", &SendOptions::default())
        .await?;
    let after = client.snapshot("session-1", hijack_id, None).await?;
    println!("{after:?}");
    client.release("session-1", hijack_id).await?;
    Ok(())
}
```

### Connect a worker to a hub

`TermBridge` keeps a worker's terminal connected to the hub, reconnecting with
a backoff. A worker supplies its session and says how to pause.

```rust,no_run
use std::sync::Arc;

use provide_uterm::bridge::{
    BoxError, BoxFuture, BridgeConfig, Hijackable, Session, TermBridge, Worker,
    DEFAULT_STEP_CHECKPOINTS,
};

struct Bot {
    session: Arc<dyn Session>,
    // The automation loop awaits this gate between actions.
    gate: Hijackable,
}

impl Worker for Bot {
    fn session(&self) -> Option<Arc<dyn Session>> {
        Some(Arc::clone(&self.session))
    }

    fn set_hijacked(&self, enabled: bool) -> BoxFuture<'_, Result<(), BoxError>> {
        self.gate.set_hijacked(enabled);
        Box::pin(async { Ok(()) })
    }

    fn request_step(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        self.gate.request_step(DEFAULT_STEP_CHECKPOINTS);
        Box::pin(async { Ok(()) })
    }
}

// `token` is the hub's worker token: without one, no worker is admitted.
async fn run(
    session: Arc<dyn Session>,
    hub: &str,
    token: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let bot = Arc::new(Bot {
        session,
        gate: Hijackable::default(),
    });
    let mut config = BridgeConfig::new(bot, "bot-1", hub);
    config.bearer_token = Some(token);

    let bridge = TermBridge::new(config)?;
    bridge.start().await?;
    // ... run the automation ...
    bridge.stop().await;
    Ok(())
}
```

### Verify an audit chain

```rust
use provide_uterm::audit::{canonical_payload, compute_record_hash, verify_records, GENESIS_HASH};
use serde_json::{json, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut record = json!({
        "seq": 1, "ts": 1.5, "mono_ns": 7, "action": "session.create",
        "principal": "alice", "tenant_id": null, "session_id": "s", "session_tenant_id": null,
        "source_ip": "", "detail": {}, "prev_hash": GENESIS_HASH,
    });
    let hash = compute_record_hash(&canonical_payload(
        record.as_object().ok_or("not an object")?,
    ));
    record["record_hash"] = Value::from(hash);
    assert!(verify_records([&record], None).ok);

    record["principal"] = Value::from("mallory");
    assert!(!verify_records([&record], None).ok);
    Ok(())
}
```

`audit::verify_audit_log` does the same for a JSON-lines file, as
`uterm audit` does.

## Binaries

| Binary | Purpose |
|---|---|
| `uterm` | `server`, `proxy`, `listen`, `share`, `tunnel`, `inspect`, `watch` and `audit` |
| `uterm-mcp` | The 28 MCP tools of the Python reference over standard input and output; needs `--url` |
| `uterm-manager` | The External Management Tier: spawns and supervises a fleet of workers |
| `uterm-live-driver` | A test tool: this port's driver for the cross-language live conformance harness |

The standalone `uterm-manager --log-level` sets the minimum severity for
`uterm.manager` diagnostics. Choose `trace`, `debug`, `info`, `warn`, `error`
or `critical`. Names ignore case and surrounding whitespace. `warning` and
`fatal` are aliases for `warn` and `critical`. Omitting the flag preserves
the provide-telemetry settings. Embedded managers use the host's logging
configuration.

## Modules

| Module | Contents |
|---|---|
| `annotation` | Built-in detection rules, the pattern detector and the streaming secret detector |
| `ansi` | BBS colour-token dialects to ANSI, and 16-colour to 256-colour or truecolor upgrades |
| `audit` | The tamper-evident audit log: writing it and verifying it |
| `auth` | Fingerprints of SSH public keys |
| `bridge` | The worker side of the terminal bridge: protocol negotiation, hijack coordination, `TermBridge` |
| `capturestate` | Capture sessions that outlive a server restart, and the previous sessions they leave |
| `channels` | Typed-channel negotiation over the inline control channel |
| `cli` | The `uterm` command line, the hosted server behind `uterm server`, audit-log verification |
| `client` | `HijackClient` (REST) and `ControlWsClient` (control-channel WebSocket) |
| `colors` | Truecolor SGR to 256-colour or 16-colour downgrades |
| `connectors` | What a hosted session connects to: telnet, SSH, WebSocket, a demonstration in memory (`shell`), a program of this machine (`pty`), a capture socket (`pty_capture`), a small command shell for admins (`ushell`), or a type of your own |
| `controlchannel` | The DLE/STX codec for control messages inline with terminal data |
| `controlplane` | Session, token, approval, lease and graphical-target records, in memory or `SQLite` |
| `ctrlmsg` | Control-message builders and the link-pattern registry |
| `deckmux` | Collaborative presence, control transfer, derived names and colours |
| `defaults` | Shared default hosts, ports and limits |
| `detection` | Prompt-detection rules, key/value extraction, flow execution, screen buffering |
| `embed` | In-process sessions for a host application: upstream, clients and a byte interceptor |
| `emulator` | The terminal emulator a session feeds its output to |
| `fanout` | One command to many sessions, with divergence detection |
| `fileio` | Secure recording sinks, BBS screen files and colour palettes |
| `filters` | Input filters that consume telnet and escape sequences |
| `frames` | WebSocket frame schemas, builders and codec |
| `gateway` | The SSH gateway, which lets people in by their registered keys, and a telnet listener that bridges to a remote terminal WebSocket |
| `graphical` | Graphical targets and their tenant-scoped registry |
| `gui` | Graphical console sessions and the PNG encoder |
| `hub` | `TermHub`: workers, browsers, leases, roles, resume tokens, approvals, routing |
| `lineeditor` | Readline-style line editing for terminal input |
| `livedriver` | The driver behind `uterm-live-driver` |
| `manager` | The External Management Tier: a supervised fleet of worker processes and its REST API |
| `mcp` | The MCP tool server behind `uterm-mcp` |
| `people` | Tenants, and the persons that quotas, leases, groups and presence tell apart |
| `policy` | Pure role, lease and session gates shared with the other ports |
| `pty` | The PTY connector, the capture socket and PAM login notifications (Unix) |
| `pycompat` | CPython-exact JSON, `repr()` and `round()` |
| `recording` | Recording stores: JSONL files, in memory, none |
| `redaction` | Redaction of logs, captures and live streams |
| `render` | Snapshots to ANSI, structured text segments and images |
| `replay` | Rebuilds and replays sessions from JSONL logs |
| `sanitizer` | Keystroke unescaping and sanitization |
| `screen` | ANSI stripping, CP437 and UTF-8 decoding, screen scraping |
| `server` | The hosted server library: HTTP and WebSocket routes over the hub |
| `serverauth` | Authentication, authorization, API keys, JWT/JWKS, egress rules |
| `serverconfig` | The TOML server configuration: schema, defaults, validation |
| `session` | Terminal-session interfaces, prompt waiting, send-and-expect |
| `sessionlogger` | The JSONL session logger |
| `shell` | `ushell`, a small command shell inside the terminal; `uterm server` hosts it as a session of that type, and keeps it to `security.ushell_block_private_addresses` |
| `termsession` | A transport and an emulator joined into a session |
| `transports` | Telnet, WebSocket and SSH client transports |
| `tunnel` | The tunnel token and invite lifecycle |
| `tunnelclient` | The client side of `uterm share`, `uterm tunnel` and `uterm inspect` |
| `vnc` | RFB and litevirt console clients, and the human VNC relay |
| `vt` | The in-memory VT102/Linux screen, reproducing pyte's behaviour |

## Interoperability

The Python packages are the reference. The tests replay corpora that were
recorded from `CPython` and are shared between the ports: they read the files
committed under the Go and TypeScript ports, `spec/` and `conformance/fuzz/` in
place. Tests and corpora are in the repository, not in the published crate.

The live conformance harness runs each port's client against each port's
server over real sockets. This crate takes both roles, and CI's `live-matrix`
job has a leg for its server.

Set `presence` to `true` for a shared roster and advisory turns. With someone
waiting, an idle turn passes after `auto_transfer_idle_s` seconds (default 30,
zero disables automatic transfer). A turn leaves input permissions and hijack
leases unchanged. Each waiting tab sees its own queued keys. The default
`keystroke_queue` is `display`. In `replay` mode the browser asks before
sending those keys unless `keystroke_replay_confirm` is explicitly disabled.

Known differences:

- The server warns about `governance.external_connectors` because it cannot
  load Python modules. It also warns when `tunnel.token_transport` is set
  to anything other than `cookie`.
- A shared secret in a published key set (`"kty": "oct"`) checks nothing: what
  is published is no secret. Neither server starts with a JWKS and HMAC anyway.
- Tokens signed with Ed448, `ES512` or `ES256K` are refused: the library that
  checks signatures knows none of them. Ed25519, `ES256`, `ES384`, `RS*`, `PS*`
  and `HS*` are checked.
- An `https` webhook whose URL has an IPv6 address for a host cannot be reached
  through `security.egress_proxy_url`: the HTTP client fails after the
  `CONNECT`. Nothing is sent.
- Smaller ones are listed in the documentation of the module concerned.

What each port serves is in the repository's
[protocol matrix](https://github.com/provide-io/provide-uterm/blob/main/docs/protocol-matrix.md) and
[security parity matrix](https://github.com/provide-io/provide-uterm/blob/main/docs/security-language-parity.md).

## Hardening

- `unsafe` code is forbidden in this crate (`unsafe_code = "forbid"`).
- `clippy::all` and `clippy::pedantic` are denied, and so are `unwrap`,
  `expect`, `panic!`, `todo!`, string slicing by index and printing to the
  process streams in library code. Exceptions are `#[allow]`ed one by one.
- Integer overflow checks stay on in release builds.
- `proptest` properties sit beside the unit tests, and `fuzz/` holds
  `cargo-fuzz` targets for the surfaces that read untrusted input.
- `cargo deny` checks advisories, licences and sources (crates.io only), and
  `cargo audit` and `cargo machete` run beside it.

`make quality-gate` runs formatting, lints, tests, rustdoc, a line-coverage
floor and the supply-chain checks; `make fuzz-smoke` runs each fuzz target
briefly, and `make mutation-gate` changes the security-critical modules one
operator at a time and fails if the tests do not notice. Porting rules are in
[`PORTING.md`](https://github.com/provide-io/provide-uterm/blob/main/packages/provide-uterm-rust/PORTING.md).

The `server_browser_frame` and `server_worker_frame` fuzz targets open a
loopback TCP connection for each input. On shared hosts, set
`UTERM_FUZZ_SOCKET_DELAY_MS` to an integer from 1 to 1000 to pause before
each connection. For example, 20 limits each process to at most 50 new
connections per second. By default there is no pause.

## Licence

AGPL-3.0-or-later. Copyright (c) 2025-2026 provide.io llc.
