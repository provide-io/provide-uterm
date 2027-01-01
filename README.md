# uterm

<p align="center">
  <img src="https://raw.githubusercontent.com/provide-io/provide-uterm/main/docs/images/uterm-banner.png" alt="uterm" width="420">
</p>

<p align="center">
  <a href="https://github.com/provide-io/provide-uterm/actions/workflows/ci.yml"><img src="https://github.com/provide-io/provide-uterm/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="https://github.com/provide-io/provide-uterm/actions/workflows/release-governance.yml"><img src="https://github.com/provide-io/provide-uterm/actions/workflows/release-governance.yml/badge.svg" alt="Release Governance"></a>
  <a href="https://github.com/provide-io/provide-uterm/actions/workflows/codeql.yml"><img src="https://github.com/provide-io/provide-uterm/actions/workflows/codeql.yml/badge.svg" alt="CodeQL"></a>
  <a href="https://github.com/provide-io/provide-uterm/actions/workflows/container-scan.yml"><img src="https://github.com/provide-io/provide-uterm/actions/workflows/container-scan.yml/badge.svg" alt="Container Scan"></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/security-policy-blue.svg" alt="Security Policy"></a>
  <a href="https://www.python.org/downloads/"><img src="https://img.shields.io/badge/python-3.11%E2%80%933.14-blue.svg" alt="Python 3.11–3.14"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-green.svg" alt="License: AGPL-3.0"></a>
</p>

**uterm** lets you open a terminal session in a browser, invite a teammate to watch,
and hand over keyboard control without starting a second shell. With recording enabled,
you can rewind the session to see which command ran and what it printed.

You can also open a remote desktop through uterm’s VNC relay when you need
to click through a graphical app or check what an automation did on screen.

Hosted servers and SDKs are available in Rust, Python, Go, C# and TypeScript.

[Compare servers and SDKs](docs/protocol-matrix.md) · [Documentation by task](docs/README.md) · [Roadmap](docs/roadmap/README.md) · [Recorded demos](demo/README.md) · [Deployment](#deployment)

## How a session works

Imagine a deployment stalls while a teammate is watching it over SSH.
With the SSH session running through uterm, you can join the same session,
see the output, and take over typing. If the issue is in a graphical app,
open the desktop through the VNC relay instead.

```mermaid
flowchart LR
    B["Browser"] <--> U["uterm server"]
    C["CLI or MCP client"] <--> U
    U <--> S["Shell or SSH session"]
    U <--> W["Remote worker"]
    U <--> V["VNC desktop"]
```

- **Connect.** The server hosts a named session or connects to a worker.
  In the browser, xterm.js renders terminal text and noVNC displays a remote desktop.
- **Share control.** A terminal viewer can follow the output. Operators can
  share the keyboard or take exclusive control for a limited time.
- **Review.** With terminal recording enabled, you can step back through
  saved screens after the command finishes. The desktop demos below use
  separate browser recordings.

| I want to… | Start here |
| --- | --- |
| Watch a teammate and take over typing | [Shared terminal walkthrough](https://uterm.io/?demo=desktop#recordings) |
| Find a process that already finished | [Watch btop and rewind](https://uterm.io/demos/replay/) |
| Use a remote desktop in my browser | [VNC setup and diagram](#remote-desktops-over-vnc) |
| Run uterm locally | [Quick start](#quick-start) |
| Choose a server implementation | [Deployment](#deployment) |

## Quick start

To try the Python server locally, build the browser assets from this checkout.
You’ll need Git, Python 3.11 or later, [uv](https://docs.astral.sh/uv/), Node.js 26 or later, and npm 10 or later.

```bash
git clone https://github.com/provide-io/provide-uterm.git
cd provide-uterm
uv sync --frozen --group dev
npm ci
npm run build:frontend
uv run --frozen uterm server --host 127.0.0.1 --port 27780
```

Open [the local health check](http://127.0.0.1:27780/api/health) in a browser.
Look for `"ready": true` and `"active_sessions": 1`. The default session is an
in-memory demo shell. Use the [PTY connector](#terminal-transports) to run
operating system commands.

The [dashboard](http://127.0.0.1:27780/app/) requires authentication. A fresh
browser can return `401` even when the health check succeeds. The default
loopback server uses `dev_token` and writes a local credential to
`~/.cache/uterm/dev_token`. Keep it private. Press **Ctrl+C** to stop the server.

Leave the server running. In a second terminal in the same checkout, sign in
and open the dashboard with a one-time link.

```bash
uv run --frozen uterm open --url http://127.0.0.1:27780
```

Add `--no-browser` to print the link instead. Keep the link private.

Once signed in, open **ushell** and try `/nick Ada` followed by
`/say hello`. Press Enter after each command. Choose the session name to
switch sessions or open it in **Panels**. Use the magnifying glass to find
actions and change the interface theme. From a terminal, **Ctrl+Shift+F6**
moves focus to local keyboard and screen reader controls.

[Keyboard controls and collaboration](packages/provide-uterm-frontend/README.md#keyboard-and-screen-reader-controls)

## Remote desktops over VNC

### How the desktop reaches your browser

The Python server bridges **two connections**. Your browser only needs to
reach uterm. The uterm server needs network access to the desktop’s VNC port.
The desktop runs the apps and sends screen updates using the Remote Framebuffer
protocol (RFB).

```mermaid
flowchart TB
    B["Browser · noVNC"]
    U["uterm · Python relay"]
    D["Desktop host · VNC server"]
    B <-->|"1 · Binary WebSocket carrying RFB"| U
    U <-->|"2 · RFB over TCP or TLS"| D
```

1. **Browser to uterm.** The console opens a dedicated WebSocket. An HTTPS
   page uses `wss://`, and an HTTP page uses `ws://`. The URL identifies the
   worker, the active control lease (called a `hijack` in the API), and the desktop target.
2. **uterm to desktop.** The server looks up `target_id` in its configured
   graphical targets, then opens the upstream socket. In the [lab configuration](scripts/uterm-server.vnc-lab.example.toml),
   `lab-vnc-plain` uses TCP port 5900 and `lab-vnc-tls` starts TLS on port 5901.
   Encryption on this connection is configured separately from browser WSS.

The desktop has its own stream. It does not use the terminal WebSocket,
the HTTP inspection channel, or a separate `uterm tunnel` command.

### What happens when you click?

```mermaid
sequenceDiagram
    participant B as Browser
    participant U as uterm relay
    participant D as VNC desktop
    B->>U: Open WebSocket with worker, lease and target IDs
    U->>U: Check identity, role and lease ownership
    alt Access denied
        U-->>B: Close WebSocket (1008)
    else Access granted
        U->>D: Connect to registered target
        B->>U: Request screen update
        U->>D: Forward RFB request
        D-->>U: Updated screen regions
        U-->>B: Binary WebSocket frames
        B->>U: Pointer click
        U->>U: Check input policy
        alt Input allowed
            U->>D: Forward click
            D-->>U: Screen changes
            U-->>B: Redraw affected pixels
        else Input denied
            U->>U: Drop click
        end
    end
```

An operator or admin needs an active lease for the session. A terminal viewer
role alone cannot open the relay. The input filter checks keyboard, pointer,
and clipboard events. Screen updates can continue when input is blocked.

<details>
<summary>WebSocket route and implementation</summary>

```text
/worker/{worker_id}/hijack/{hijack_id}/gui/vnc?target_id={target_id}
```

Follow the [browser URL builder](packages/provide-uterm-frontend/src/vnc-url.ts),
[relay route](packages/provide-uterm-server/src/provide/uterm/server/bridge/routes/ws_gui_vnc.py),
[target connection](packages/provide-uterm-server/src/provide/uterm/server/vnc_upstream.py),
and [RFB input filter](packages/provide-uterm/src/provide/uterm/vnc/rfb_filter.py).
The relay reports close code `1013` if the upstream connection is unavailable.

</details>

### Try a desktop session

The default demo shell has no desktop attached. Start a VNC server and
register it as an `rfb` target before opening the console for that session.

- [Run the Docker lab](docker/vnc-lab/README.md) and [inspect the example targets](scripts/uterm-server.vnc-lab.example.toml).
- [Compare VNC relay support by server](docs/security-language-parity.md#human-vnc-relay).
- Watch [drawing with a mouse](https://uterm.io/features/graphical/#drawing), [a control handoff](https://uterm.io/features/graphical/#handoff), or [nested desktops](https://uterm.io/features/graphical/#nested). These recordings use scripted actions on real desktops.

## Architecture

```mermaid
graph TB
    subgraph Browser
        UI["Terminal UI<br/>Operator Dashboard<br/>Inspect View"]
    end

    subgraph Server ["Hosted server"]
        Hub["TermHub Bridge<br/><i>roles, leases, presence</i>"]
        Runtime["Session Host<br/><i>lifecycle, recording, policy</i>"]
        Connectors["Connectors<br/><i>shell, ushell, Telnet, SSH, WebSocket, PTY, capture</i>"]
    end

    subgraph Workers
        Agent["Worker / Agent"]
        AI["AI Tools (MCP)<br/><i>28 session control tools</i>"]
    end

    subgraph CLI
        Proxy["uterm proxy / listen"]
        Inspect["uterm inspect"]
        Share["uterm share / tunnel"]
    end

    UI <-->|"WebSocket<br/>(control + terminal)"| Hub
    Hub <--> Runtime
    Runtime <--> Connectors
    Agent <-->|"Bridge WS"| Hub
    AI -.->|"tool calls"| Agent
    Inspect <-->|"CHANNEL_HTTP<br/>(tunnel)"| Hub
    Share <-->|"binary tunnel"| Hub
    Proxy <-->|"gateway"| Hub
```

**Control channel** — JSON control frames (snapshots, hijack state, presence, analysis, browser-originated HTTP-inspect actions) are DLE/STX-framed and mixed inline with raw terminal bytes in the same WebSocket stream. Non-terminal WebSocket payloads must use the public framing helpers; CI rejects bare JSON sends on terminal/control WebSocket paths.

**Session model** — Named sessions with pluggable connectors, lifecycle management, JSONL recording, and policy enforcement.

**Bridge** — TermHub coordinates workers and browsers, enforces viewer/operator/admin roles, manages hijack ownership leases, and supports reconnect/resume tokens.

---

## Core Capabilities

### Session Control (Bridge)

In shared mode, multiple operators can type. For exclusive control, acquire a temporary lease, send input, then release it so the worker can resume.

- **Roles** — `viewer` (observe only), `operator` (input in shared mode), `admin` (full hijack control)
- **Control leases** — the owner renews the lease with a heartbeat or releases it when done
- **Input modes** — `hijack` (exclusive, one owner) or `open` (shared, all operators can type)
- **Session resumption** — browser reconnect restores role and hijack ownership via opaque tokens

```mermaid
sequenceDiagram
    participant B as Browser (admin)
    participant H as TermHub
    participant W as Worker

    B->>H: POST /hijack/acquire
    H->>W: control: pause
    H-->>B: {ok: true, hijack_id}
    B->>H: POST /hijack/send {keys: "ls\r"}
    H->>W: input: "ls\r"
    W-->>H: terminal output
    H-->>B: terminal output
    B->>H: POST /hijack/release
    H->>W: control: resume
```

### Terminal Transports

Pluggable connectors behind a unified session model:

| Connector | What it does |
|-----------|-------------|
| `shell` | In-memory demo with built-in commands such as `/help` |
| `telnet` | Remote telnet (RFC 854) |
| `ssh` | Remote SSH (asyncssh) |
| `websocket` | WebSocket upstream |
| `ushell` | Built-in commands for administrators. Only admins can create, view or join these sessions. |
| `pty` | Run a local process in a pseudoterminal. An administrator sets the program and its environment. |
| `pty_capture` | Observe output from an existing terminal through a capture socket. |

The **gateway** converts between protocols: browser WebSocket ↔ telnet/SSH backends with ANSI color mode negotiation.

### Logging in over SSH

`uterm gateway` lets people open sessions with a plain `ssh`, by public key alone.
The server decides who may do what; the gateway only proves which key signed in.

```bash
uterm gateway init ./keys            # makes the keys, prints the [[auth.gateways]] lines for the server
uterm gateway run --server https://uterm.example.com --id office --keys ./keys
uterm ssh-key add ~/.ssh/id_ed25519.pub   # each person once; or on the page /app/ssh-keys
ssh -p 2222 build@gateway.example.com     # the session "build"; without a name, a list to choose from
```

How it works and what it refuses: [`docs/decisions/ard-ssh-gateway-login.md`](docs/decisions/ard-ssh-gateway-login.md).

### Tunnel Sharing & HTTP Inspection

Share terminals and inspect HTTP traffic through multiplexed binary tunnels.

```mermaid
graph LR
    subgraph "Tunnel Protocol (one WebSocket)"
        C0["0x00 Control"]
        C1["0x01 Terminal"]
        C2["0x02 TCP"]
        C3["0x03 HTTP"]
    end

    CLI["uterm share<br/>uterm inspect"] --> C0 & C1 & C2 & C3
    C0 & C1 & C2 & C3 --> Server["TermHub"]
    Server --> Browser["Browser UI"]
```

- **`uterm share`** — share your local terminal through the tunnel server
- **`uterm tunnel`** — forward a local TCP port through the tunnel
- **`uterm inspect`** — HTTP reverse proxy with live traffic inspection
- **`uterm inspect --intercept`** — pause requests, forward/drop/modify from the browser

See [HTTP Inspection & Interception](docs/inspect.md) for the full protocol reference.

### Inspect HTTP traffic with interception

```bash
pip install 'provide-uterm-server[cli]'
uterm inspect 3000 --server https://your-server.example.com --intercept
```

### Collaborative Presence (DeckMux)

Real-time collaborative features on any terminal session:

- **Avatar bar** — colored circles with initials, role badges, idle/typing indicators
- **Edge indicators** — minimap-style viewport bars showing where each user is scrolled
- **Pinned cursors** — click a line to pin your position, visible to all watchers
- **Control transfer** — request/handover/auto-transfer with keystroke queue buffering

Enable per-session with `presence: true`. Works on both FastAPI and CF backends with [backend-specific recovery behavior](docs/protocol/sessions.md#deckmux-collaborative-presence).

### AI/MCP Integration

28 tools for AI agents to control terminal sessions via the [Model Context Protocol](https://modelcontextprotocol.io/):

```bash
uterm-mcp  # starts MCP server for Claude, GPT, or any MCP-compatible agent
```

Tools include `session_create`, `session_read`, `session_subscribe`, `hijack_begin`, `hijack_send`, `hijack_step`, `hijack_release`, and more. See [provide-uterm-client](packages/provide-uterm-client).

### Agent Management

Install `provide-uterm-platform[manager]` to run the [standalone worker manager](packages/provide-uterm-platform/src/provide/uterm/manager/cli.py). It accepts `--host`, `--port` and `--log-level`.

```bash
uterm-manager --host 127.0.0.1 --port 2272
```

By itself it watches the agents that register with it. To start agents as well, build the manager with `create_manager_app` and a `worker_registry` that names your worker modules.

It wants the token in `UTERM_MANAGER_API_TOKEN`, if there is one. Without it, it listens on this machine only, and answers what is asked for under a name of this machine. A web page has to be its own or of a site in `UTERM_CORS_ORIGINS`. A manager that stops ends its workers.

Process lifecycle, heartbeat monitoring, auto-respawn, fleet pause/resume, timeseries metrics, and WebSocket status broadcasting. See [provide-uterm-platform](packages/provide-uterm-platform).

---

## CLI Tools

| Entry Point | Purpose |
|-------------|---------|
| `uterm` | Terminal proxy, sharing, tunneling, inspection |
| `uterm server` | Hosted reference server with sessions, auth, UI (subcommand of `uterm`) |
| `uterm-mcp` | MCP server for AI agents |
| `uterm-manager` | Agent swarm orchestration |

### `uterm` commands

| Command | Description |
|---------|-------------|
| `proxy HOST PORT` | Browser WS → telnet/SSH proxy |
| `listen WS_URL` | Telnet client → WebSocket |
| `gateway init DIR`, `gateway run` | SSH login: `ssh SESSION@host` opens a session for whoever's key is registered |
| `ssh-key add\|list\|remove` | Your SSH keys at a server; an admin's own and everybody's |
| `share [CMD]` | Share local terminal via tunnel |
| `tunnel PORT` | Forward TCP port via tunnel |
| `inspect PORT` | HTTP traffic inspection (add `--intercept` for pause/edit) |
| `watch` | TUI for watching HTTP tunnel traffic |
| `audit verify PATH` | [Verify an audit log](docs/worm-audit.md) |
| `server` | [Start the hosted server](#quick-start) |
| `doctor [--port PORT] [--json]` | Check the runtime, PTY, frontend, local port and development token permissions |
| `open [--url URL] [--no-browser]` | Sign in to the local dashboard with a one-time ticket |
| `mcp-config [--url URL] [--role ROLE]` | Print an MCP host configuration for `uterm-mcp` with the viewer role by default |
| `worker --id NAME --socket PATH -- CMD [ARGS...]` | [Keep a program running between local attachments](docs/persistent-worker.md) on Unix |
| `attach --socket PATH` | Connect directly to the running terminal. Press Ctrl+] to detach |

Run `uterm --version` or `uterm -V` to identify the local CLI, for example
`uterm 0.8.0 (Rust)`. The npm command is `uterm-ts --version`. This identifies
the executable you ran. A remote server can use another language or version.
Use `doctor --json` for runtime and server package details.

With the server running locally, use `uterm open` in another terminal. It reads the
local development token, requests a ticket from the loopback server and opens
the dashboard in your browser. Use `--no-browser` to print the link for manual
use. Treat that link as private. It expires after two minutes or one use.
Each server keeps tickets in memory, so restarting it invalidates unused links.
The browser exchanges the ticket for an HTTP-only cookie and follows a redirect
to the dashboard without the ticket in the address bar.

For automation, `uterm doctor --json` writes one JSON object to standard output.
Each entry in `checks` has a stable `name`, a `status` and a human-readable
`message`. The six names in order are `runtime`, `pty`, `server`, `frontend`,
`port` and `dev-token`. Use the names and statuses for decisions. Messages vary
by platform and may contain local paths. A `WARN` leaves `ok` true. Any
`FAIL` sets `ok` to false and the command exits with status 1.

See the [recorded local setup walkthrough](demo/onboarding/README.md) for
installation, sign-in and creating a session.

---

## Embed uterm in an application

### Embed a terminal in FastAPI

After building the frontend in [Quick start](#quick-start), save this local
echo example as `example.py`. It accepts unauthenticated connections, so keep
it on loopback and use sample text only.

```python
from fastapi import FastAPI, WebSocket
from provide.uterm.fastapi_utils import mount_terminal_ui

app = FastAPI()
mount_terminal_ui(app)


@app.websocket("/ws/raw/demo/term")
async def echo(ws: WebSocket):
    await ws.accept()
    async for text in ws.iter_text():
        await ws.send_text(text)
```

Run `uv run --frozen uvicorn example:app --host 127.0.0.1 --port 0`.
Append `/terminal/terminal.html` to the address Uvicorn prints. Type a few
characters to see them echoed over the page’s default WebSocket connection.
Press **Ctrl+C** in the server terminal to stop the example.

<details>
<summary>Customize the React application or use web components</summary>

### Extend the browser application

Browser consumers can register CSS theme tokens, navigation entries, custom page kinds,
and one authentication adapter without importing internal source paths:

```tsx
import {
  App,
  applyThemeTokens,
  createUtermExtensionRegistry,
} from "provide-uterm-app";

const extensions = createUtermExtensionRegistry();
extensions.register({
  id: "my-console",
  themeTokens: { "--bg-primary": "#050302" },
  navigation: [{ id: "reports", label: "Reports", href: "/reports", pageKind: "reports" }],
  pages: [{ kind: "reports", component: ({ bootstrap }) => <h1>{bootstrap.title}</h1> }],
  auth: {
    resolve: async () => ({ subject: "external-user", roles: ["reader"] }),
    authorize: (identity, capability) =>
      identity.roles.includes("reader") && capability === "reports.read",
  },
});

applyThemeTokens(document.documentElement, extensions.snapshot().themeTokens);
root.render(<App bootstrap={bootstrap} extensions={extensions} />);
```

The public React package also exports `SessionPage`, `TerminalHost`, `ReplayPage`, and
`HijackHost`. The framework-neutral `provide-uterm-frontend` package exports
`TerminalElement`, `UtermSessionElement`, `registerUtermElements`, and the DeckMux types.
Import `DeckMux` from the explicit `provide-uterm-frontend/deckmux` subpath. Other package
subpaths expose the terminal and session elements and DeckMux CSS directly.

These browser packages are private source packages, not registry artifacts. Supported
consumers install them from a reviewed local checkout and let a TypeScript-aware bundler
such as Vite compile the exported source. The consumer verification fixture exercises
that exact installation, typecheck, JavaScript, and CSS build path.

</details>

## Installation

Choose the package for your integration. For the browser dashboard, follow the
[source quick start](#quick-start). The published 0.5.6 server wheel lacks
the built frontend assets. Installing server extras alone cannot supply them.
The tables describe the manifests in this checkout.

```bash
pip install provide-uterm                  # core only
pip install 'provide-uterm[emulator]'      # + pyte screen emulation
pip install 'provide-uterm-server[cli]'    # CLI tools (uterm, incl. `uterm server`)
pip install 'provide-uterm-server[server,cli]' # server and CLI dependencies
pip install 'provide-uterm-client[all]'    # client + MCP tools
```

**provide-uterm extras:**

| Extra | Installs | Required for |
|-------|----------|-------------|
| `[emulator]` | pyte, wcwidth, unicodedata2 | Screen state tracking |
| `[ssh]` | asyncssh | SSH transport |
| `[client]` | httpx2 | HTTP client |
| `[all]` | everything above | Full core feature set |

**provide-uterm-server extras:**

| Extra | Installs | Required for |
|-------|----------|-------------|
| `[server]` | fastapi, uvicorn, pyjwt, websockets, cryptography, provide-uterm-annotation | Reference server |
| `[cli]` | fastapi, uvicorn, websockets, textual, httpx2, provide-uterm-annotation | CLI tools |
| `[tunnel]` | httpx2, uvicorn, websockets, fastapi | Tunnel sharing |
| `[gateway]` | asyncssh, websockets | Telnet/SSH gateways |
| `[annotation]` | provide-uterm-annotation | Pattern detection and annotations |
| `[all]` | Everything above and emulator dependencies | Full server feature set |

---

## Deployment

Choose a [hosted server](docs/protocol-matrix.md) for direct access to
local processes and connectors. For an edge deployment, review the
[Worker feature differences](docs/cloudflare-divergence-matrix.md).

[Watch one Python client use all five servers](https://uterm.io/?demo=five-servers#recordings).

The [Docker Compose example](docker/README.md) has a service for each hosted
server and a local Python Worker. To start just the Rust server, run
`docker compose -f docker/docker-compose.yml up --build server-rust`.
See the [Compose file](docker/docker-compose.yml) for port mappings and configuration.

Run one active FastAPI server. Its live sessions, leases and pending approvals
stay in memory. With SQLite on disk, resume tokens and registered SSH gateway
keys can survive a restart. See [FastAPI durability](docs/decisions/ard-fastapi-durability-posture.md)
for the deployment check.


For the [Python container smoke test](docker/README.md), run
`docker compose -f docker/docker-compose.yml up --build server`.
The mounted configuration tests startup with JWT authentication. For the
Worker, follow the [Wrangler setup](packages/provide-uterm-cloudflare/README.md#local-development).

---

## Package Ecosystem

[Rust crate](packages/provide-uterm-rust/README.md) · [Go module](packages/provide-uterm-go/README.md) · [C# library](packages/provide-uterm-csharp/README.md) · [TypeScript package](packages/provide-uterm-ts/README.md)

| Python and browser packages | Use |
|---|---|
| [provide-uterm](packages/provide-uterm/README.md) | Terminal emulation, protocols, detection, rendering and replay |
| [provide-uterm-server](packages/provide-uterm-server/) | FastAPI, CLI, tunnels and gateways |
| [provide-uterm-client](packages/provide-uterm-client/README.md) | HTTP and WebSocket clients, transports and MCP |
| [provide-uterm-platform](packages/provide-uterm-platform/) | PTY, PAM, login capture and fleet management |
| [provide-uterm-cloudflare](packages/provide-uterm-cloudflare/README.md) | Python Worker and Durable Objects |
| [provide-uterm-annotation](packages/provide-uterm-annotation/) | Session annotations |
| [provide-uterm-frontend](packages/provide-uterm-frontend/README.md) | Browser UI and xterm.js |
| [provide-uterm-app](packages/provide-uterm-app/) | Application shell |

## Control-channel parity benchmarks

These benchmarks compare how quickly each implementation decodes terminal control frames.

```bash
# Quick local check (smaller dataset, faster)
make benchmark-control-channel-quick

# Full local parity run (all backends) with JSON artifact
make benchmark-control-channel

# Equivalent direct script form
uv run python scripts/benchmark_control_channel_parity.py \
	--output-json /tmp/control-channel-parity.json
```

Optional tuning arguments: `--frame-count`, `--passes`, `--chunk-size`, `--data-size`,
`--control-size`, `--control-ratio`, `--baseline-revision`, `--seed`, `--backends`.

The script prints machine-independent normalized throughput (`x fastest`) and writes
JSON suitable for CI artifact inspection (`backends`, raw `results`, and
`normalization` payload).

CI execution:

- Dispatch the `🧪 CI` workflow (`workflow_dispatch`).
- The `control-channel-parity-benchmark` job runs for `python`, `csharp`, `go`,
  and `typescript`, writing `control-channel-parity.json` as a workflow artifact.

---

## Security & Quality

- **Auth modes** — `dev_token` (local), `jwt` (production), `header`, `api_key`, `webhook`; fail-closed on misconfiguration <!-- pragma: allowlist secret -->
- **API keys** — how a program, such as a monitor that reads `/api/metrics`, [logs in](docs/operations/runbook.md#logging-a-program-in-api-keys)
- **Security headers** — CSP, HSTS, X-Frame-Options, SRI integrity hashes (configurable per-header)
- **100% branch coverage** — enforced via `--cov-fail-under=100` in every package
- **Pre-commit** — ruff, reuse, codespell, bandit, detect-secrets on every commit; mypy/ty/frontend hooks are manual-staged
- **Security audit** — `pip-audit`, `bandit`, timing-safe token comparison

---

## Docs

The [documentation index](docs/README.md) groups guides by task.
Start with [server differences](docs/protocol-matrix.md),
[session control](docs/protocol/sessions.md), [HTTP inspection](docs/inspect.md)
or the [operations runbook](docs/operations/runbook.md).

---

## License

AGPL-3.0-or-later. Copyright (c) 2025-2026 provide.io llc.
