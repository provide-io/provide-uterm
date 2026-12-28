# uterm architecture

## 1. Which connection carries the data?

The server checks session access and routes data between a client and a worker or
a server-hosted process. The type of session determines what travels over the wire.

| Task | Browser or client connection | What happens at the server |
| --- | --- | --- |
| Type in a terminal | Terminal WebSocket | The hub routes terminal bytes and framed control messages. |
| Share a port or inspect HTTP | [Tunnel protocol](#6-tunnel-channels) | The tunnel service routes messages by channel. |
| Use a VNC desktop | [Dedicated binary WebSocket](../README.md#how-the-desktop-reaches-your-browser) | The hosted relay opens a separate RFB connection to the registered desktop over TCP or TLS. |

See the [session overview](../README.md#how-a-session-works) for the user workflow
and the [server matrix](protocol-matrix.md) for backend differences.

## 2. Inline terminal control

Terminal output and control messages share a WebSocket. The
[framing helpers](../packages/provide-uterm/src/provide/uterm/control_channel.py)
let the receiver distinguish literal terminal bytes from structured events.

### Protocol Details
- **DLE** (`0x10`) is the escape character.
- **Data**: Raw terminal bytes have their `DLE` bytes doubled (`0x10 0x10`) to escape them.
- **Control Frames**: Encoded as `DLE STX [8-hex length] : [JSON]`.
- **Discipline**: Use the public framing helpers for control messages on terminal WebSockets. The [static framing check](TESTING.md#static-protocol-checks) catches bare JSON sends on terminal/control WebSocket paths.

The length counts UTF-8 bytes. The receiver uses it to find the end of the
JSON payload, even if the message spans multiple reads.

### Control Channel Sequence

```mermaid
sequenceDiagram
    participant Browser
    participant Hub as TermHub
    participant Worker
    Browser->>Hub: WS frame (raw input, DLE-escaped)
    Hub->>Worker: forwarded input
    Worker-->>Hub: ANSI output bytes
    Hub-->>Browser: raw output (DLE-escaped)
    Worker-->>Hub: DLE STX <len>:<JSON> (snapshot)
    Hub-->>Browser: DLE STX <len>:<JSON> (presence + snapshot)
```

---

## 3. Package ecosystem

| Package | Responsibility |
| --- | --- |
| [Core](../packages/provide-uterm/) | ANSI processing, control frames, optional terminal emulator, recording and DeckMux primitives |
| [Server](../packages/provide-uterm-server/) | FastAPI application, TermHub, hosted connectors, session registry, authorization and leases |
| [Client](../packages/provide-uterm-client/) | Python SDK, HTTP and WebSocket transports and the stdio MCP server |
| [Platform](../packages/provide-uterm-platform/) | PTYs, PAM integration, native capture and process management |
| [Python Worker](../packages/provide-uterm-cloudflare/) | Worker entry point and per-session Durable Objects |
| [Annotation](../packages/provide-uterm-annotation/) | Pattern detection, annotations and redaction helpers |
| [Frontend](../packages/provide-uterm-frontend/) | TypeScript terminal widgets, xterm.js rendering and DeckMux |
| [App](../packages/provide-uterm-app/) | React routes for the dashboard, session views, Inspect and Replay |
| [Rust](../packages/provide-uterm-rust/) | Rust crate, CLI, hosted server and client |
| [Go](../packages/provide-uterm-go/) | Go module, CLI, hosted server and client |
| [C#](../packages/provide-uterm-csharp/) | .NET library, CLI, hosted server and client |
| [TypeScript](../packages/provide-uterm-ts/) | Node server, client, CLI and Cloudflare Worker |

The [backend comparison](parity-labels.md#backend-status) distinguishes
the five hosted servers from the two Cloudflare Workers. All five hosted
servers support [SSH gateway login](decisions/ard-ssh-gateway-login.md).
The Workers omit the gateway login routes.

## 4. Terminal state and collaboration

The [hub](../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/)
tracks connected workers and browsers, routes messages and manages exclusive
input leases. The worker or hosted connector supplies screen snapshots.
For example, a PTY capture connector can render a stream into a screen with
the [terminal emulator](../packages/provide-uterm/src/provide/uterm/emulator.py).

[DeckMux](protocol/sessions.md#deckmux-collaborative-presence) adds presence,
selection and typing information. The session input mode and lease owner
determine who can send input. A queued keystroke display alone does not
confirm delivery to the process.

## 5. Security and authorization

The Python [authorization service](../packages/provide-uterm-server/src/provide/uterm/server/authorization.py)
uses local decisions or delegates to a [configured webhook](EXTENSIBILITY.md#4-pluggable-authorization). See the
[security comparison](security-language-parity.md) for backend-specific controls.
The FastAPI hub checks browser access before admitting a viewer. Live output
preserves the terminal by default. An embedding application can pass an
`output_policy_gate` to `TermHub` for role-specific redaction. There is no
server setting for that gate.

The Python hub redacts terminal content before writing it to the public event
ring and EventBus. SSE, the events API and MCP event tools consume those
redacted events. Supervised operations use a private stream with a byte
limit and no public route. Recordings have separate redaction settings.
Review the [recording data guide](operations/recording-data-handling.md)
before enabling storage or sharing a session.

## 6. Tunnel channels

A [tunnel message](protocol/tunnels.md#wire-format) starts with a channel byte
and a flags byte. Channels carry control (0x00), terminal output (0x01), TCP
(0x02) and [HTTP inspection](inspect.md) (0x03). Browser Inspect actions reach
the hub as terminal control frames. The FastAPI hub forwards authorized
actions on the tunnel HTTP channel. See the [edge limitations](cloudflare-divergence-matrix.md)
before choosing a backend.

## 7. Cloudflare Durable Objects

Both the Python and TypeScript Workers route each session to a Durable Object. The
[hibernation and resume guide](operations/cf-hibernate-resume-ux.md) explains
what can be restored from SQLite and socket attachments. Compare the
[FastAPI durability decision](decisions/ard-fastapi-durability-posture.md)
when choosing where to keep state.

## 8. Model Context Protocol

The [Python MCP server](../packages/provide-uterm-client/src/provide/uterm/ai/)
exposes session discovery, snapshot reads, lease operations, fan-out,
annotations and graphical controls. Both tool authorization and server-side
permissions apply. A collaborative handoff can use `hijack_release` before
another client acquires exclusive input. Compare [MCP tools across servers](protocol/sessions.md#mcp-tools).

## 9. Multi-session fan-out

A global administrator can send input to a group in parallel or in sequence.
The Python [divergence check](../packages/provide-uterm-server/src/provide/uterm/server/bridge/fanout/_divergence.py)
compares successful outputs with the output having the highest average
similarity. It flags differences below the configured threshold. See
[fan-out authorization](security-language-parity.md#fan-out-authorization-and-governance)
for per-member checks and policy support.

## 10. Example flow through a PTY

The browser sends escaped data. The hub checks input permissions and, in
exclusive mode, lease ownership. A worker writes accepted input to the PTY
and sends output and control frames back to the hub.

The FastAPI hub maintains a bounded [outbox for each browser](../packages/provide-uterm-server/src/provide/uterm/server/bridge/browser_outbox.py).
When a slow browser falls too far behind, the hub drops queued terminal
output for that browser. When it catches up, the hub sends the last screen
and requests a fresh snapshot from the worker.

```mermaid
flowchart LR
    Browser["Browser (xterm.js)"]
    Hub["TermHub<br/>(RBAC + lease)"]
    Worker["Worker / Agent"]
    PTY["UNIX PTY"]
    Observers["Other Observers<br/>(DeckMux)"]
    Browser -->|DLE-escaped data| Hub
    Hub -->|forwarded input| Worker
    Worker --> PTY
    PTY -->|ANSI output| Worker
    Worker -->|raw bytes + snapshot frames| Hub
    Hub -->|broadcast| Browser
    Hub -->|broadcast| Observers
```
