# HTTP Inspection & Interception

## Overview

`uterm inspect` is an HTTP reverse proxy that forwards traffic to a local port while capturing structured request/response data for live viewing in the browser. With `--intercept`, requests pause before forwarding, letting you forward, drop, or modify them.

Use a local test service with synthetic data. Headers and bodies can contain
private information. Restrict access to the inspection session and its share
link. Review [session data handling](operations/recording-data-handling.md)
and [authorization hooks](EXTENSIBILITY.md#4-pluggable-authorization).

## Quick Start

```bash
# Set SERVER to your tunnel server URL. Start a test service on port 3000.
uterm inspect 3000 --server "$SERVER" --listen-port 8300

# From another terminal, send traffic through the proxy.
curl http://127.0.0.1:8300/
```

The [Python CLI](../packages/provide-uterm-server/src/provide/uterm/cli/inspect.py)
binds to loopback. Choose an explicit proxy port so callers know where to
connect. The target port printed at startup is the upstream service.
To pause requests, add `--intercept`. The default timeout forwards them.
Use `--intercept-timeout 60 --intercept-timeout-action drop` to drop a
request after one minute without a decision.

## CLI Flags

| Flag | Default | Description |
|------|---------|-------------|
| `PORT` | (required) | Target HTTP port to inspect |
| `--server URL` | (required) | Tunnel server URL |
| `--listen-port PORT` | 0 (auto) | Local proxy listen port |
| `--intercept` | off | Pause requests for browser action |
| `--intercept-timeout SEC` | 30 | Seconds to wait for browser action |
| `--intercept-timeout-action` | forward | Action on timeout: `forward` or `drop` |
| `--token TOKEN` | — | Bearer token for API auth, overrides the token file |
| `--token-file PATH` | Application token file | Read the bearer token from a file |
| `--display-name NAME` | http:PORT | Override session display name |

## Browser UI

Open the inspect page. The CLI prints a viewing link when supplied by the server. Use an authorized operator session to control interception. The UI shows:

- **Request list** — method, URL, status, duration, size for each request
- **Detail panel** — click a request to see captured headers and available body data
- **Inspect toggle** — ON/OFF. When OFF, inspection and request pauses are disabled
- **Intercept toggle** — ON/OFF. When ON, requests pause with a PAUSED badge

The [body encoder](../packages/provide-uterm-server/src/provide/uterm/tunnel/http_proxy.py)
includes `body_size` in bytes. Binary content types set `body_binary`.
Other bodies over 256 KiB set `body_truncated`. Neither includes
`body_b64`. This limit applies to displayed data, not forwarded payloads.

### Intercept Workflow

1. Enable intercept (click toggle or start with `--intercept`)
2. Send HTTP requests to the proxy port
3. Requests appear in the list with **PAUSED** badge
4. Click a paused request to see details
5. Choose an action:
   - **Forward** — send request to target unchanged
   - **Drop** — block the request, client gets 502
   - **Modify & Forward** — edit headers/body, then send modified request

## Protocol Reference

The inspect feature crosses two protocol layers:

- Proxy/tunnel worker ↔ server: HTTP inspection messages use `CHANNEL_HTTP` (`0x03`) in the binary tunnel protocol.
- Browser ↔ server: inspect actions and toggles are DLE/STX-framed control messages on the browser terminal/control WebSocket. The server authorizes them with the same input permission model used for terminal input: viewers cannot mutate inspect/intercept state; operators/admins can in open mode, and the active dashboard owner can in hijack mode.

### Proxy → Browser

**`http_req`** — captured request:
```json
{"type": "http_req", "id": "r1", "ts": 1234567890.0, "method": "POST",
 "url": "/api/data", "headers": {"content-type": "application/json"},
 "body_size": 14, "body_b64": "eyJ0ZXN0IjogdHJ1ZX0=", "intercepted": true}
```

**`http_res`** — captured response:
```json
{"type": "http_res", "id": "r1", "ts": 1234567890.1, "status": 200,
 "status_text": "OK", "headers": {"content-type": "application/json"},
 "body_size": 12, "body_b64": "eyJvayI6IHRydWV9", "duration_ms": 12.3}
```

**`http_intercept_state`** — current intercept/inspect mode:
```json
{"type": "http_intercept_state", "enabled": true, "inspect_enabled": true,
 "timeout_s": 30, "timeout_action": "forward"}
```

### Browser → Proxy

Browsers send these payloads as DLE/STX control frames to the hub. The hub relays authorized messages to the tunnel worker as `CHANNEL_HTTP` frames.

Resolve each paused request with one `http_action` frame. The following examples are alternatives.
```json
{"type": "http_action", "id": "r1", "action": "forward"}
```

```json
{"type": "http_action", "id": "r1", "action": "drop"}
```

```json
{"type": "http_action", "id": "r1", "action": "modify",
 "headers": {"X-Injected": "value"}, "body_b64": "bmV3IGJvZHk="}
```

**`http_intercept_toggle`** / **`http_inspect_toggle`**:
```json
{"type": "http_intercept_toggle", "enabled": true}
```

```json
{"type": "http_inspect_toggle", "enabled": false}
```

## Architecture

```
Client (curl/browser/agent)
  │
  ▼
┌──────────────────┐
│  uterm inspect   │  Local HTTP reverse proxy (ASGI/uvicorn)
│  proxy           │  Captures req/res, applies intercept gate
└──────┬───────────┘
       │ CHANNEL_HTTP frames (binary WS)
       ▼
┌──────────────────┐
│  Tunnel Server   │  FastAPI TermHub or CF Durable Object
│  (relay)         │  Routes frames between proxy and browsers
└──────┬───────────┘
       │ Control channel WS
       ▼
┌──────────────────┐
│  Browser UI      │  provide-uterm-app: components/inspect/* +
│  (inspect page)  │  useInspectWs.ts + stores/inspectStore.ts
│                  │  Shows traffic, intercept toggles, action buttons
└──────────────────┘
```

The `InterceptGate` class (`tunnel/intercept.py`) manages pending requests as `asyncio.Future` objects. When intercept is enabled, the proxy awaits a browser decision (forward/drop/modify) or times out.
