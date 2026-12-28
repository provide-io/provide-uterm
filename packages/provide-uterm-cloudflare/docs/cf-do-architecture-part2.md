# Cloudflare tunnels and HTTP inspection

[Durable Object architecture](cf-do-architecture.md) · [Deploy the Worker](../README.md) · [Inspect traffic](../../../docs/inspect.md)

## Example request and response on channel 0x03

```jsonl
{"type":"http_req","id":"r1","ts":1711000000.0,
 "method":"POST","url":"/api/login",
 "headers":{"content-type":"application/json"},
 "body_size":16,"body_b64":"eyJ1c2VyIjoiYWRtaW4ifQ=="}

{"type":"http_res","id":"r1","ts":1711000000.089,
 "status":200,"status_text":"OK",
 "headers":{"content-type":"application/json"},
 "body_size":15,"body_b64":"eyJ0b2tlbiI6ImFiYyJ9",
 "duration_ms":89}
```

For a nonempty text body up to 256 KiB, the proxy includes `body_b64`.
Larger text bodies set `body_truncated`. Binary content sets `body_binary`.
These fields describe the inspection copy.

## Tunnel access

`POST /api/tunnels` returns a worker bearer token and separate `share_url`
and `control_url` links. Each link carries a one-time `?invite=` value.
The Worker exchanges the invite for an HttpOnly cookie for the viewer or
operator. Treat both links as credentials. See the [tunnel API](../src/provide/uterm/cloudflare/api/_tunnel_api.py)
and [cookie handling](../src/provide/uterm/cloudflare/entry/share_tokens.py).

- At creation `ttl_s` defaults to one hour and is limited to 60–86,400 seconds.
- Owners and admins can revoke access with `DELETE /api/tunnels/{id}/tokens`
  or rotate credentials with `POST /api/tunnels/{id}/tokens/rotate`.

## CLI commands

Set `SERVER` to your server URL and `TUNNEL_ID` to the inspection tunnel ID.
Use the [Python CLI](../../../README.md#cli-tools) with the required access.

```bash
uterm share --server "$SERVER" -- htop
uterm tunnel 8080 --server "$SERVER"
uterm inspect 3000 --server "$SERVER"
uterm watch "$TUNNEL_ID" --server "$SERVER"
```

### Browser Views

| Route | View | Data Source |
|-------|------|-------------|
| `/app/session/{id}` | Terminal viewer | Channel 0x01 via hijack widget |
| `/app/operator/{id}` | Terminal + controls | Channel 0x01 via hijack widget |
| `/app/inspect/{id}` | HTTP request list + detail | Channel 0x03 via direct WS |
| `/s/{id}?invite=...` | Share or control link (CF) | One-time invite exchange |

### Key Files

| File | Role |
|------|------|
| `tunnel/protocol.py` | Binary frame encode/decode, channel constants |
| `tunnel/types.py` | `TunnelTokenState`, `HttpRequestMessage`, `HttpResponseMessage` |
| `tunnel/client.py` | Async WebSocket tunnel client with reconnect |
| `tunnel/pty_capture.py` | PTY spawn and TTY attach |
| `tunnel/http_proxy.py` | Body encoding rules, log formatting |
| `tunnel/fastapi_routes.py` | FastAPI `/tunnel/{id}` WS route (channels 0x01-0x03) |
| `cli/share.py` | `uterm share` CLI |
| `cli/tunnel.py` | `uterm tunnel` CLI |
| `cli/inspect.py` | `uterm inspect` CLI |
| CF `api/tunnel_routes.py` | DO binary frame handler |
| CF `api/_tunnel_api.py` | `POST /api/tunnels`, share URL auth |
| CF `entry/` | Route registration package: `/tunnel/`, `/s/`, `/api/tunnels`, `/app/inspect/` (dispatch in `entry/handlers.py` + `entry/registry.py`) |
| Frontend `provide-uterm-app` inspect UI (`components/inspect/*` + `useInspectWs.ts` + `stores/inspectStore.ts`) | Live HTTP request list + detail pane |

### Pyodide Runtime Fixes

| Issue | Fix |
|-------|-----|
| JS ArrayBuffer not `isinstance(bytes)` | `to_py()`/`to_bytes()` before check |
| `provide.uterm.cloudflare.api.*` import fails | `try/except` with flat path fallback |
| Worker WS triggers JWT decode | Skip `browser_role_for_request()` for `socket_role == "worker"` |

---

## Known Platform Quirks

| Quirk | Symptom | Fix |
|-------|---------|-----|
| `ctx.id.name` is a string, and may be missing in an alarm | Wrong KV key, wrong worker_id in events | `_derive_worker_id()` falls back to the database, `_lazy_init_worker_id()` to the URL |
| `kv.put(key, val, expirationTtl=N)` silently fails | KV entries never expire | Don't set TTL; the entry goes when its session is deleted |
| There is no `webSocketOpen()` event | No snapshot, nobody hears of a worker | Everything in `fetch()` before the 101, see `join()` |
| `ws is self.worker_ws` always False after hibernation | Worker close not detected | Use `_socket_role(ws)` from attachment |
| `in-memory browser_sockets` empty after hibernation | Broadcasts go nowhere | Use `ctx.getWebSockets()` in `broadcast_to_browsers()` |
| CF Bot Fight Mode blocks `urllib.request` default UA | E2E HTTP helpers get 403 | Add `User-Agent` header in E2E helpers |
| Pyodide `importlib.resources` broken for bundled text | `FileNotFoundError` on asset load | Use `Path(__file__)` fallback in `assets.py` |
