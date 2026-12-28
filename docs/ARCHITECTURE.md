# uterm architecture

## 1. Which connection carries the data?

The server checks session access and routes data between a client and a worker or
a server-hosted process. The type of session determines what travels over the wire.

| Task | Browser or client connection | What happens at the server |
| --- | --- | --- |
| Type in a terminal | Terminal WebSocket | The hub routes terminal bytes and framed control messages. |
| Share a port or inspect HTTP | [Tunnel protocol](#6-tunnel-channels) | The tunnel service routes messages by channel. |
| Use a VNC desktop | [Dedicated binary WebSocket](../README.md#how-the-desktop-reaches-your-browser) | The Python relay opens a separate RFB connection to the registered desktop over TCP or TLS. |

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
- **Discipline**: Non-terminal WebSocket payloads must be sent through the public framing helpers. The [static framing check](TESTING.md#static-protocol-checks) catches bare JSON sends on terminal/control WebSocket paths.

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
| [Cloudflare](../packages/provide-uterm-cloudflare/) | Worker entry point and per-session Durable Objects |
| [Annotation](../packages/provide-uterm-annotation/) | Pattern detection, annotations and redaction helpers |
| [Frontend](../packages/provide-uterm-frontend/) | TypeScript terminal widgets, xterm.js rendering and DeckMux |
| [App](../packages/provide-uterm-app/) | React routes for the dashboard, session views, Inspect and Replay |

The [backend comparison](parity-labels.md#backend-status) also covers Go, C#
and the subset of HTTP routes mounted by the TypeScript server.

## 4. Terminal state and collaboration

The [hub](../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/)
tracks connected workers and browsers, routes messages and manages exclusive
input leases. The worker or hosted connector supplies screen snapshots.
For example, a PTY capture connector can render a stream into a screen with
the [terminal emulator](../packages/provide-uterm/src/provide/uterm/emulator.py).

[DeckMux](protocol-matrix.md#deckmux-collaborative-presence) adds presence,
selection and typing information. The session input mode and lease owner
determine who can send input. A queued keystroke display alone does not
confirm delivery to the process.

## 5. Security and authorization

The [authorization service](../packages/provide-uterm-server/src/provide/uterm/server/authorization.py)
uses local decisions or delegates to a configured webhook. See the
[security comparison](security-language-parity.md) for backend-specific controls.
The live terminal stream, diagnostic events and recordings have different
audiences and redaction settings. Review the [recording data guide](operations/recording-data-handling.md)
before enabling storage or sharing a session.

## 6. Tunnel channels

A [tunnel message](protocol-matrix.md#wire-format) starts with a channel byte
and a flags byte. Channels carry control (0x00), terminal output (0x01), TCP
(0x02) and [HTTP inspection](inspect.md) (0x03). Browser Inspect actions reach
the hub as terminal control frames. The FastAPI hub forwards authorized
actions on the tunnel HTTP channel. See the [edge limitations](cloudflare-divergence-matrix.md)
before choosing a backend.

## 7. Cloudflare Durable Objects

The Worker routes sessions to Durable Objects. The
[hibernation and resume guide](operations/cf-hibernate-resume-ux.md) explains
what can be restored from SQLite and socket attachments. Compare the
[FastAPI durability decision](decisions/ard-fastapi-durability-posture.md)
when choosing where to keep state.

## 8. Model Context Protocol

The [MCP server](../packages/provide-uterm-client/src/provide/uterm/ai/)
exposes session discovery, snapshot reads, lease operations, fan-out,
annotations and graphical controls. Both tool authorization and server-side
permissions apply. A collaborative handoff can use `hijack_release` before
another client acquires exclusive input.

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
