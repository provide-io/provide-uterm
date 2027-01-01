# Compare servers and SDKs

[Documentation](README.md) / [Security controls](security-language-parity.md) / [Worker differences](cloudflare-divergence-matrix.md)

All five languages ship a server and a client library. You can mix client and
server languages. Choose a runtime first, then check the platform constraints
and integrations below.

See the [architecture overview](ARCHITECTURE.md) and the [full Node route list](protocol/typescript.md#node-route-inventory).

## Compare hosted servers

| Feature | Rust | Python | Go | C# | TypeScript |
|---|---|---|---|---|---|
| Install | [Crate](../packages/provide-uterm-rust/README.md) | [Package](../packages/provide-uterm/README.md) | [Module](../packages/provide-uterm-go/README.md) | [Library](../packages/provide-uterm-csharp/README.md) | [Node package](../packages/provide-uterm-ts/README.md) |
| Hosted session types | 7 | 7 | 7 | 7 | 7 |
| [MCP tools](protocol/sessions.md#mcp-tools) | 28 | 28 | 28 | 6 (lease only) | 28 |
| Browser advertises MCP | Yes | Yes | Yes | No | Yes |
| [Recording webhook](operations/recording-store-parity.md) | Yes | Yes | Yes | No | Yes |
| [Access JWT verification](security-language-parity.md#identity-and-access) | Yes | App JWT only | Yes | Yes | Yes |
| [WebP input](#image-formats-in-ushell) | Yes | Yes | No | Yes | Yes |
| BMP and TIFF input | Yes¹ | Yes | No | No | Yes |
| Separate edge Worker | No | Yes | No | No | Yes |

¹ Rust excludes YCbCr and Lab TIFFs. See [deployment differences](#differences-that-affect-deployment)
for platform limits, authentication and settings.

**Deploying at the edge?** The Python and TypeScript Workers run on Durable
Objects. They have a [different feature set](cloudflare-divergence-matrix.md#matrix)
from the hosted servers. For example, neither Worker hosts the SSH gateway
login routes, the VNC relay or multi-session fan-out.

## What all five hosted servers support

| Task | Shared features | Reference |
|---|---|---|
| Connect a terminal | Shell, ushell, Telnet, SSH, WebSocket, PTY and PTY capture | [Hosting scenarios](../conformance/live/hosting.json) |
| Control a session | Browser and worker sockets, snapshots, events, resume and exclusive control leases | [Session control](protocol/sessions.md) |
| Collaborate | Presence, idle transfer, queued input, approvals and multi-session fan-out | [Turns and queues](protocol/sessions.md#deckmux-collaborative-presence) |
| Share or inspect | Tunnels, share links, watch, HTTP interception and message limits | [Tunnels](protocol/tunnels.md) |
| Manage logins | SSH gateway, UTF-8 or CP437, login capture, recording and replay | [Capture and recovery](protocol/capture.md) |
| Manage access | Roles, API keys, identity and authorization webhooks, GUI control and VNC relay | [Security controls](security-language-parity.md) |
| Run a fleet | Agent manager, saved state, health probes and provide-telemetry request context | [Operations](protocol/operations.md) |

## Embedded workers and viewers (unreleased)

| Capability | Rust | Python | Go | C# | TypeScript |
|---|---|---|---|---|---|
| [Persistent PTY and local attachment](persistent-worker.md) | Unix | Unix | Unix | Unix | Node on Unix |
| [External session status and control leases](persistent-worker.md#add-a-hub) | Hosted | Hosted | Hosted | Hosted | Node |
| [Host control alongside local attachment](persistent-worker.md#embed-a-worker) | SDK | SDK | SDK | SDK | SDK |
| Initial grid, local resize, environment and working directory | CLI and SDK | CLI and SDK | CLI and SDK | CLI and SDK | CLI and SDK |
| Output filter before transmission | SDK | SDK | SDK | SDK | SDK |
| [Host prompt and reply](local-overlay.md) | SDK and CLI | SDK and CLI | SDK and CLI | SDK and CLI | SDK and CLI |
| Attachment events and child exit status | SDK | SDK | SDK | SDK | SDK |
| External recording and full-screen repaint | Hosted | Hosted | Hosted | Hosted | Node |
| [Output policy](output-policy.md) | Hosted | Hosted | Hosted | Hosted | Node |

The [browser elements](../packages/provide-uterm-frontend/EMBED.md) are one
shared frontend for all five servers. The [worker pairing test](../tests/interop/worker.py)
uses a loopback hub fixture. It checks native worker and attachment binaries
independently of the hosted server matrix. The [external session test](../tests/interop/external.py)
starts real loopback servers and checks the worker through the session and
control APIs. Its late browser checks the optional snapshot field
`ansi_repaint` against a continuously updated emulator. Output policies
disable that field. The [restart test](../tests/interop/worker_lifecycle.py) checks
which port can recover an abandoned worker socket.

## Differences that affect deployment

**Rust** supports Ed25519, ES256, ES384 and the RS, PS and HS families.
Ed448, ES512 and ES256K are unavailable. HTTPS webhooks to literal IPv6
addresses fail through the configured egress proxy. Rust and Node use IPv4
when a listen hostname resolves to both address families.

**Python** includes the FastAPI mount helper, generated OpenAPI schema,
Swagger UI and ReDoc. Other servers cannot load Python connector modules.

**Go** returns a protocol error for an unknown MCP tool. Python returns a
tool result. Go replaces an isolated JSON surrogate with U+FFFD where
Python uses `?`. See the [MCP contract](protocol/sessions.md#mcp-tools).

**C#** exposes the six lease tools on `/mcp`. Its browser hello reports
`mcp_supported=false` and there is no standalone MCP program. The
[settings table](../packages/provide-uterm-csharp/src/Provide.Uterm/ServerConfig/SettingTable.cs)
lists startup refusals including webhook recording storage, custom screen
intervals, several governance integrations and session idle timeout.

**TypeScript** runs sessions as the Node server account. It cannot verify a
Unix socket peer UID and refuses `pam.require_peer_uids`. See the
[Node routes and CLI](protocol/typescript.md) and
[settings](../packages/provide-uterm-ts/README.md#settings).

### Image formats in ushell

Every server reads PNG, APNG, GIF and JPEG. C# adds WebP. Rust, Python and
TypeScript also read WebP, BMP and TIFF.
The [TypeScript package](../packages/provide-uterm-ts/README.md) lists its
decoder restrictions. Python supports additional formats through Pillow.

## How to verify interoperability

A complete [live run](../conformance/live/README.md) covers **300 cells**.

| Check | Calculation | What a pass means |
|---|---|---|
| 250 client/server cells | 5 clients × 5 servers × 10 [scenarios](../conformance/live/scenarios/) | The pair met the scenario expectations and matched the Python pair after normalization. |
| 50 hosting cells | 5 servers × 10 [hosting cases](../conformance/live/hosting.json) | Each server exercised seven connector types, including extra cases for SSH encoding, a revoked SSH key and a late Telnet peer. |

For one server language, look for **50 client/server results and 10 hosting
results**. A client language participates in 50 client/server results. Hosting
uses the harness as the browser, so those results count once per server.

The [testing guide](TESTING.md) separates live interoperability from fixture,
browser, Worker and packaging checks. A clean run establishes the behavior
covered by those scenarios. It cannot establish support for every setting.
