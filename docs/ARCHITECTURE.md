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
- **Discipline**: Non-terminal WebSocket payloads must be sent through the public framing helpers. CI runs `scripts/check_bare_json_ws_sends.py` to catch bare JSON sends on terminal/control WebSocket paths.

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

## 3. Package Ecosystem

| Package | Purpose | Key Technologies | Architectural Role |
| :--- | :--- | :--- | :--- |
| **`provide-uterm`** (Core) | Shared terminal primitives and ANSI processing. | Python 3.11+, `pyte`, `aiosqlite`. | The **"Brain"**. Implements screen state, ANSI decoding, and the `DeckMux` collaboration logic. |
| **`provide-uterm-server`** | The orchestration hub (**TermHub**). | FastAPI, `uvicorn`, `websockets`. | The **Reference Hub**. Orchestrates sessions, manages RBAC/Leases, and provides the reference self-hosted backend. |
| **`provide-uterm-cloudflare`** | Serverless Edge backend. | Cloudflare Workers, Durable Objects (DO). | The **Edge Hub**. Provides a distributed version of TermHub with each session isolated in a Durable Object. |
| **`provide-uterm-client`** | Programmatic access and AI tools. | `httpx`, `mcp`. | The **Interface Layer**. Provides the Python SDK and MCP tools for AI agents. |
| **`provide-uterm-platform`** | Host-side interaction (PTY/Agent). | Local PTYs, PAM auth. | The **Agent Tier**. Manages local process lifecycle and bridges real PTYs to the virtual control plane. |
| **`provide-uterm-frontend`** | Browser-based terminal UI. | TypeScript, `xterm.js`, Vanilla CSS. | The **User Interface**. Implements the `DeckMux` UI and terminal rendering. |
| **`provide-uterm-annotation`** | Streaming secret detection + redaction. | Python, regex pattern sets. | The **Redaction Tier**. Detects and redacts credentials/secrets in terminal streams (boundary-aware streaming), enforced at 100% coverage with its own CI job. |
| **`provide-uterm-app`** | Application shell. | TypeScript, React, Vite. | The **App Shell**. Composes the frontend widgets (terminal, hijack, inspect, presence) into the routed single-page application. |

---

## 4. Deep-Dive Implementation Analysis

### ANSI Engine (`ansi.py`)
A sophisticated normalization engine that handles legacy "dialects" (BBS pipe codes, tilde codes, TWGS brace tokens) and upgrades them to modern 256-color or TrueColor. It ensures that output from older systems is rendered with high fidelity in modern browsers.

### TermHub (`hub/core.py`)
The central orchestration engine in the server package. It uses a service-composition architecture to manage:
- **State Management**: Tracking active workers and browsers.
- **Messaging**: Routing data between participants.
- **Hijack Ownership**: Managing exclusive control leases for terminal input.

### DeckMux (Collaboration Layer)
Treats collaboration as a first-class citizen rather than an afterthought.
- **Presence**: Real-time visibility into observers with adjective-animal naming and deterministic HSL colors.
- **Transfer Manager**: Manages the "Lease" logic. When an operator is idle, control can automatically transfer or be requested.
- **Keystroke Queuing**: Allows observers to "type ahead" while waiting for control, with their input displayed as ephemeral overlays for others.

---

## 5. Security & Authorization
- **Pluggable Authorization (`authorization.py`)**:
    - **LocalProvider**: Standard RBAC with roles: `viewer`, `operator`, `admin`.
    - **WebhookProvider**: Delegates every decision to an external API, allowing integration into large enterprise systems.
- **Tunnel Security**: Uses in-memory tokens for binary tunnels, supporting IP binding and automatic token rotation/sweeping to prevent unauthorized access to session streams.
- **Terminal output egress**: A browser enters the hub membership table only after its live terminal WebSocket is authenticated and authorized. That live viewer stream preserves the exact gameplay screen by default; a program that embeds the hub can pass `TermHub` an `output_policy_gate` to apply role-scoped redaction. No server setting configures one. Diagnostic egress is a separate, stricter boundary: the public event ring, EventBus, SSE, events API, and MCP event tools always receive write-time-redacted terminal content. Server-owned supervised operations use a private, byte-bounded raw stream that is not exposed by a route.

---

## 6. Tunnel channels
The system defines a **Channel-Based Multiplexing** protocol over WebSockets for tunneling. This is distinct from the browser control channel: browser inspect actions are DLE/STX control frames to the hub, and the hub relays authorized inspect actions to tunnel workers on `0x03`.

- `0x00`: **Control** (Resize, heartbeat).
- `0x01`: **Terminal** (Raw PTY bytes).
- `0x02`: **TCP Forwarding** (Raw socket data).
- `0x03`: **HTTP Inspection** (Structured JSON for captured requests/responses).

---

## 7. Edge Backend: Cloudflare Durable Objects
The `provide-uterm-cloudflare` package allows the control plane to run entirely serverless at the network edge.
- **Durable Objects (DO)**: Each terminal session is orchestrated by a single DO instance.
- **SQLite Persistence**: DOs use attached SQLite storage to persist session metadata, chat, and annotations, ensuring high performance without a central database bottleneck.

---

## 8. AI Agent Integration: Model Context Protocol (MCP)
AI models (like Claude) can securely participate in terminal sessions using the **Model Context Protocol (MCP)**.
- **MCP Server**: Exposes tools for session discovery, hijack control, snapshot capture, and collaboration.
- **Collaborative AI**: An agent can not just "read" the terminal, but also place visual **annotations** on the screen or participate in the **DeckMux chat** to coordinate with human operators.

---

## 9. Fleet Orchestration: Multi-Session Fan-Out
The Fan-Out controller allows an authenticated global administrator to broadcast input to N target sessions simultaneously. Session-scoped administrators and operators cannot invoke fan-out.
- **Divergence Detection**: Uses `difflib.SequenceMatcher` ratio (gestalt pattern-matching similarity) to compare output deltas across sessions, immediately flagging servers where the response differs from the majority.
- **Sequential Mode**: Supports rolling deployments with automatic halting on detected failures.

---

## 10. End-to-End Data Flow
1. **Browser Input**: Terminal input is DLE-escaped data; browser-originated controls are DLE/STX-framed JSON.
2. **Hub Ingestion**: The Hub decodes the stream and validates the `hijack` lease.
3. **Worker Dispatch**: Input bytes are forwarded to the Worker (Agent).
4. **Agent/PTY**: The local agent writes the bytes to the UNIX PTY.
5. **Execution & Output**: The PTY emits ANSI output, which the agent captures.
6. **Snapshot & Broadcast**: The Hub updates its emulator, captures a screen snapshot, and broadcasts raw bytes and metadata to all observers via the `DeckMux` layer. Each browser has an outbox of its own (`bridge/browser_outbox.py`), so one that reads slowly holds up nobody else; what may wait for it is bounded, and past the bound it is sent the last screen when it reads again.

```mermaid
flowchart LR
    Browser["Browser (xterm.js)"]
    Hub["TermHub<br/>(RBAC + lease)"]
    Worker["Worker / Agent"]
    PTY["UNIX PTY"]
    Observers["Other Observers<br/>(DeckMux)"]
    Browser -->|DLE/STX input| Hub
    Hub -->|forwarded input| Worker
    Worker --> PTY
    PTY -->|ANSI output| Worker
    Worker -->|raw bytes + snapshot frames| Hub
    Hub -->|broadcast| Browser
    Hub -->|broadcast| Observers
```

---

## Conclusion
`provide-uterm` is a **Terminal Orchestration Platform** that abstracts the terminal into a stateful, collaborative, and programmable data plane. It bridges human operators, automated orchestration, and AI agents into a single, cohesive, and fully audited environment.
