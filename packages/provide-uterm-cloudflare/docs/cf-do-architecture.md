# Cloudflare Durable Object Architecture

## Overview

Each terminal session in the CF deployment runs inside a `SessionRuntime` Durable Object.
The DO acts as the central arbitration point for one worker channel: it holds WebSocket
connections for the runtime worker and any number of browser clients, persists hijack leases
and snapshots in SQLite, and publishes events to all connected browsers.

```mermaid
graph LR
    B1[Browser A] -->|WS /ws/browser/…| DW[Default Worker]
    B2[Browser B] -->|WS /ws/browser/…| DW
    B1 -->|REST /hijack/…| DW
    DW -->|DO stub| DO[SessionRuntime DO]
    W[TermBridge worker] -->|WS /ws/worker/…| DW
    DO <-->|KV.put/delete| KV[(SESSION_REGISTRY KV)]
    DO <-->|SQLite| DB[(DO SQLite)]
    subgraph DO[SessionRuntime DO]
        SR[session_runtime/]
        SS[SqliteStateStore]
        HC[HijackCoordinator]
    end
```

### Request flow for a browser WS connection

```mermaid
sequenceDiagram
    participant B as Browser
    participant DW as Default Worker
    participant DO as SessionRuntime DO
    participant KV as KV Registry

    B->>DW: GET /ws/browser/{id}/term (Upgrade: websocket)
    DW->>DO: fetch(request)
    DO->>DO: _lazy_init_worker_id()
    DO->>DO: _resolve_principal() [JWT check]
    DO->>DO: WebSocketPair.new()
    DO->>DO: serializeAttachment("browser:admin:worker-id")
    DO->>B: server.send(hello + hijack_state + snapshot)  [before 101]
    DO->>DW: Response(101, web_socket=client)
    DW->>B: 101 Switching Protocols
```

---

## Key Files

| File | Role |
|------|------|
| `do/session_runtime/` | Main DO class package (`runtime.py` + `fetch.py`/`lifecycle.py`/`io.py`/`auth.py`/`ws_helpers.py`): lifecycle, auth, routing |
| `do/session_runtime/ws_helpers.py` | `_WsHelperMixin`: socket keying, role resolution, send helpers |
| `do/persistence.py` | `persist_lease()` / `clear_lease()` module-level functions |
| `state/store.py` | `SqliteStateStore`: all SQLite I/O |
| `state/registry.py` | `update_kv_session()` / `list_kv_sessions()`: KV fleet registry |
| `api/ws_routes.py` | `handle_socket_message()`: browser/worker frame dispatch |
| `api/http_routes/` | REST hijack routes package (`_dispatch.py`/`_hijack.py`/`_recording.py`/`_session.py`/`_shared.py`): acquire/send/release/step/snapshot |
| `bridge/hijack.py` | `HijackCoordinator` + `HijackSession` (in-memory lease state) |

---

## Lifecycle: `fetch()` → Hibernation Handlers

```mermaid
stateDiagram-v2
    [*] --> fetch: HTTP/WS request
    fetch --> webSocketMessage: 101 returned, socket active
    webSocketMessage --> webSocketMessage: more frames
    webSocketMessage --> webSocketClose: client closes
    webSocketMessage --> webSocketError: transport error
    webSocketClose --> [*]
    webSocketError --> [*]
    fetch --> alarm: setAlarm() scheduled
    alarm --> alarm: reschedule (KV heartbeat)
    alarm --> [*]: no active lease or worker

    note right of fetch
        join(): serializeAttachment,
        greet the socket, tell the others,
        KV write (worker connect)
    end note
    note right of alarm
        auto-release expired lease
        KV heartbeat refresh
    end note
```

The CF Hibernation API splits the WS lifecycle across four entry points, and
waking up is a fifth. Understanding
why logic lives where it does requires knowing when each fires.

### `fetch(request)` — every HTTP/WS request

Called on every inbound request, including WS upgrades. It is the only handler
that runs synchronously before the 101 response is returned to the client.

**All that a socket's arrival means happens here.** workerd has no event for a
socket that opened: whatever waits for one never runs. `fetch()` accepts the
socket and calls `join()` (`do/session_runtime/lifecycle.py`), which

- writes on the socket what it is (`serializeAttachment`),
- tells a **browser** where things stand: hello with a resume token, who else is
  there, who holds the hijack, and the last screen,
- shows a **raw** socket the last screen as plain text,
- installs a **worker** as the current generation, tells all others, and writes
  the KV entry.

A worker that arrives at a hijacked session is told to pause first. If that
fails it is not taken in, and the upgrade is answered with 409.

### Waking up — the constructor

An idle object is evicted after some ten seconds, and its sockets stay open. The
next event starts a new runtime, whose constructor reads the state from SQLite
and then calls `recall_sockets()`: every socket of `ctx.getWebSockets()` goes
back to its place by its attachment. A worker counts only if its generation is
the stored one, and a browser holds the hijack again only if the stored lease
agrees with its attachment.

A lease that ran out during the sleep is restored as well. Nobody holds it, but
the worker still waits, and the alarm that is due then tells it to go on.

### `webSocketMessage(ws, message)` — every inbound WS frame

Delegates to `handle_socket_message()` (in `api/ws_routes.py`) for JSON
frames. Raw sockets bypass JSON parsing and push bytes directly to the worker.

### `webSocketClose(ws, code, reason, was_clean)` — socket closed by client or network

**Critical:** After hibernation, `self.worker_ws` is `None` because in-memory
state is reset on wake. Using `ws is self.worker_ws` to identify the worker
socket always returns `False` post-hibernation. Instead, `_socket_role(ws)`
reads the socket's serialized attachment to determine the role.

```python
# WRONG (breaks after hibernation):
if ws is self.worker_ws:
    ...

# CORRECT:
role = self._socket_role(ws)  # reads deserializeAttachment()
wid = self._socket_worker_id(ws)
```

### `webSocketError(ws, error)` — transport error

Same role-recovery logic as `webSocketClose()`. Removes the socket and
broadcasts `worker_disconnected` if applicable.

### `alarm()` — scheduled wakeup

Used for two purposes. There is one alarm per object, so it is set for whichever
comes first:
1. **Lease expiry**: if the hijack lease `expires_at ≤ now`, auto-release it,
   clear SQLite, push `resume` control to the worker, broadcast hijack state.
2. **KV refresh**: if the worker is connected, bring the KV entry up to date and
   reschedule the alarm at `now + KV_REFRESH_S` (60s). An entry that is up to date
   is not written again. A worker's arrival alone sets no alarm, because the
   object would then be woken every minute for nothing.

---

## Attachment Serialization Format

Every WebSocket accepted by the DO has a `serializeAttachment()` / `deserializeAttachment()`
pair used to encode state that must survive hibernation.

**Format:** `"<socket_type>:<browser_role>:<worker_id>"`

| Field | Values | Example |
|-------|--------|---------|
| `socket_type` | `browser`, `worker`, `raw` | `browser` |
| `browser_role` | `admin`, `operator`, `viewer` | `admin` |
| `worker_id` | arbitrary string | `e2e-abc123` |

Examples:
```
"browser:admin:my-worker-id"
"worker:admin:my-worker-id"
"raw:admin:my-worker-id"
```

`_socket_role()`, `_socket_browser_role()`, and `_socket_worker_id()` all parse
this format. They also handle the legacy plain-string format (`"browser"`, `"worker"`)
for backward compatibility, and fall back to a `ws._ut_role` instance attribute
set in `fetch()` when `serializeAttachment()` raises (rare, but happens in some
test environments).

**Why `worker_id` is in the attachment:**

The object is named after its session, and `ctx.id.name` says so. A runtime of an
older date does not tell an alarm the name. Then the id is read from the
`runtime_activations` table, and `webSocketClose()` / `webSocketError()` can also
take it from the attachment.

---

## Worker ID Resolution: `_lazy_init_worker_id()`

`ctx.id.name()` always returns `"default"` for name-addressed DOs in the CF Python
runtime (Pyodide). The actual `worker_id` is in the request URL path.

`_lazy_init_worker_id(request)` is called at the top of `fetch()`. It parses the
URL path for known prefixes (`/ws/worker/`, `/ws/browser/`, `/ws/raw/`, `/worker/`,
`/api/sessions/`) and extracts the first path segment after the prefix.

This is a one-time fix-up: once `self.worker_id` is set to a non-`"default"` value,
subsequent calls are no-ops.

---

## In-Memory State vs. SQLite State

The DO keeps both in-memory and SQLite state. They serve different purposes.

| State | In-memory | SQLite |
|-------|-----------|--------|
| `worker_ws` | Current WS handle (lost on hibernation) | — |
| `browser_sockets` | `dict[ws_key, ws]` (lost on hibernation) | — |
| `raw_sockets` | `dict[ws_key, ws]` (lost on hibernation) | — |
| `browser_hijack_owner` | `dict[ws_key, hijack_id]` (lost on hibernation) | — |
| `hijack.session` | `HijackSession` (lease state) | `session_state.hijack_id/owner/expires_at` |
| `last_snapshot` | Latest terminal screen | `session_state.last_snapshot_json` |
| `input_mode` | `"hijack"` or `"open"` | `session_state.input_mode` |
| Resume tokens | — | `resume_tokens` table |
| Event log | — | `session_events` table |

On cold start (after hibernation or eviction), `_restore_state()` reads SQLite and
reconstructs `hijack.session`, `last_snapshot`, and `input_mode`. Active WebSocket
handles cannot be restored from SQLite; they're re-acquired via `ctx.getWebSockets()`
when needed (see `broadcast_to_browsers()`).

---

## SQLite Schema (`SqliteStateStore`)

### `session_state`
One row per worker_id. Upserted via `INSERT … ON CONFLICT DO UPDATE`.

| Column | Type | Description |
|--------|------|-------------|
| `worker_id` | TEXT PK | Session identifier |
| `hijack_id` | TEXT | Active lease ID (NULL if no hijack) |
| `owner` | TEXT | Lease owner string |
| `lease_expires_at` | REAL | Unix timestamp (NULL if no hijack) |
| `last_snapshot_json` | TEXT | JSON-serialized terminal snapshot |
| `event_seq` | INTEGER | Monotonic event sequence counter |
| `input_mode` | TEXT | `"hijack"` or `"open"` |
| `updated_at` | REAL | Unix timestamp of last write |

### `session_events`
Ring buffer of terminal events. Pruned to `max_events_per_worker` (default 2000).
Writes use `SAVEPOINT` for crash atomicity.

| Column | Type | Description |
|--------|------|-------------|
| `worker_id` | TEXT | FK to session_state |
| `seq` | INTEGER | Monotonic sequence number |
| `ts` | REAL | Unix timestamp |
| `event_type` | TEXT | Frame type (`term`, `snapshot`, etc.) |
| `payload_json` | TEXT | Full JSON frame |

### `resume_tokens`
One-time-use tokens for WS session resumption (see [Resume Tokens](#resume-tokens)).

| Column | Type | Description |
|--------|------|-------------|
| `token` | TEXT PK | `secrets.token_urlsafe(32)` |
| `worker_id` | TEXT | Worker this token is bound to |
| `role` | TEXT | Browser role at time of issue |
| `was_hijack_owner` | INTEGER | 1 if browser held hijack when it disconnected |
| `created_at` | REAL | Unix timestamp |
| `expires_at` | REAL | Unix timestamp (TTL enforced on read) |

### Compatibility shim in `_run()`

CF Workers `sql.exec(sql, *params)` takes variadic positional args. Python's
`sqlite3` cursor expects a params tuple. `SqliteStateStore._run()` tries the
variadic form first; if it raises, it falls back to the tuple form. This lets
the same store class run in both the Pyodide runtime and unit tests without mocking.

---

## Fleet Registry: Workers KV

`SESSION_REGISTRY` is a Cloudflare KV namespace. Each DO writes its session
status under `session:{worker_id}`.

- **Write path:** `update_kv_session()`, called from `join()` (worker connect)
  and `alarm()` (refresh).
- **Disconnect:** `update_kv_session(connected=False)` marks the entry as stopped
  and keeps it, for the digests of a tunnel's tokens are in it and its agent comes
  back with one. Only an entry that is there for nothing but a worker's connection,
  with no description and no tokens, goes with it.
- **Tokens:** the tunnel API writes the digests into the same entry, and KV may
  show it for up to a minute as it was before. So the Default Worker first tells
  the object (`/_internal/tunnel-invite/{id}/credentials`) that they change now.
  The object forgets the old ones at once, and neither believes nor writes back an
  entry whose `credentials_at` is older.
- **Delete path:** `DELETE /api/sessions/{id}`: the object closes every socket and
  keeps a tombstone, and the Default Worker then deletes the entry. An entry that
  is gone ends the tunnel's tokens as well.
- **Read path:** `list_kv_sessions()` in the Default Worker's `GET /api/sessions`
  handler (fleet scope). KV is eventually consistent; entries may lag up to ~60s
  globally.
- **No TTL on entries:** CF Python (Pyodide) cannot pass kwargs to `kv.put()` to
  set `expirationTtl`. Entries are removed with their session. The alarm
  corrects the entry if it is no longer true.

---

## Hijack Lease Lifecycle

1. `POST /hijack/{id}/acquire` → `HijackCoordinator.acquire()` creates a
   `HijackSession` in memory, `persist_lease()` writes it to SQLite and schedules
   an alarm at `lease_expires_at`.
2. Browser WS key is recorded in `browser_hijack_owner[ws_key] = hijack_id`.
3. `POST /hijack/{id}/send` → validates owner, calls `push_worker_input()`.
4. `POST /hijack/{id}/release` (or alarm expiry) → `HijackCoordinator.release()`,
   `clear_lease()` NULLs the SQLite row, `push_worker_control("resume")` un-pauses
   the worker.
5. On browser disconnect: `_remove_ws()` clears `browser_hijack_owner[ws_key]`.
   The lease itself remains active — another browser can re-acquire.

---

## Resume Tokens

When a browser connects, `fetch()` creates a resume token in SQLite and includes
it in the hello message. The browser stores it in `sessionStorage`.

```mermaid
sequenceDiagram
    participant B as Browser
    participant DO as SessionRuntime DO
    participant DB as DO SQLite

    Note over B,DO: Initial connect
    B->>DO: WS connect /ws/browser/{id}/term
    DO->>DB: create_resume_token(token, worker_id, role, ttl)
    DO->>B: hello {resume_supported: true, resume_token: "abc…"}
    B->>B: sessionStorage.setItem("uterm_resume_id", "abc…")

    Note over B,DO: WS drops (network blip / CF idle timeout)
    B--xDO: connection lost

    Note over B,DO: Reconnect
    B->>DO: WS connect (new socket)
    DO->>DB: create_resume_token(token2, …)  [fresh token for new session]
    DO->>B: hello {resume_supported: true, resume_token: "tmp…", resumed: false}
    B->>DO: {"type": "resume", "token": "abc…"}
    DO->>DB: get_resume_token("abc…")  [validate + TTL check]
    DO->>DB: revoke_resume_token("abc…")
    DO->>DO: serializeAttachment("browser:admin:worker-id")  [restore role]
    DO->>DB: create_resume_token(token3, worker_id, role, ttl)
    DO->>B: hello {resumed: true, role: "admin", resume_token: "xyz…"}
    DO->>B: hijack_state
    DO->>B: last_snapshot
    B->>B: sessionStorage.setItem("uterm_resume_id", "xyz…")
```

On reconnect, the browser sends `{"type": "resume", "token": "…"}` as its first
message. `_handle_resume()` in `ws_routes.py`:

1. Looks up the token in `SqliteStateStore.get_resume_token()` (returns `None`
   if expired or already revoked).
2. Validates `record["worker_id"] == runtime.worker_id` (prevents cross-session replay).
3. Revokes the old token (`DELETE` from `resume_tokens`).
4. Updates the socket's `serializeAttachment` with the restored role.
5. Issues a new token.
6. Sends a `hello` with `resumed: True` + new token + hijack state + snapshot.

Invalid or expired tokens are silently ignored — the browser keeps its fresh
anonymous session from the initial hello.

Token TTL is fixed at 300s (5 minutes). The value is read via
`getattr(self.config, "resume_ttl_s", 300)`, but `CloudflareConfig` has no
`resume_ttl_s` field, so the 300s default always applies — there is currently
no config field or env var to override it.

---

## `broadcast_to_browsers()`

After hibernation, `self.browser_sockets` is an empty dict (in-memory state reset).
`broadcast_to_browsers()` calls `ctx.getWebSockets()` as the primary source of
live sockets, falling back to the in-memory dict only if `getWebSockets()` raises.
Each socket's role is re-checked via `_socket_role()` (attachment) to skip worker
and raw sockets.

---

## Auth Flow

```
fetch(request)
  ├── /ws/worker/…  → compare_digest(token, worker_bearer_token)   [constant-time]
  └── everything else → _resolve_principal(request)
        └── mode=jwt      → decode_jwt() → JWKS fetch → principal or 401
```

`browser_role_for_request()` is called after auth passes to derive the role
from the JWT claim.

Worker connections use a shared secret (`WORKER_BEARER_TOKEN`) rather than a JWT.
In `jwt` mode, `from_env()` raises `ValueError` if this secret is not set.

> **As-built:** `jwt` is the only reachable auth mode. `config.from_env()`
> raises `ValueError` for any `AUTH_MODE` other than `jwt` (the worker is
> always internet-facing), so the legacy `dev`/`none` branches that still
> exist in `do/session_runtime/auth.py` (`_resolve_principal` and
> `browser_role_for_request` returning `"admin"`) are dead code no valid
> config can reach.

---

## Tunnel System

The tunnel system enables tmate-style terminal sharing, TCP port forwarding, and HTTP
traffic inspection through a multiplexed binary WebSocket protocol.

### Architecture Overview

```
┌─────────────────────────────────────────────────────────────────────────┐
│                           Local Machine                                 │
│                                                                         │
│  uterm share [cmd]    uterm tunnel <port>    uterm inspect <port>      │
│       │                     │                       │                   │
│  ┌────┴────┐          ┌────┴────┐           ┌──────┴──────┐           │
│  │ PTY I/O │          │ TCP     │           │ HTTP Proxy  │           │
│  │ ch 0x01 │          │ ch 0x02 │           │ ch 0x01+03  │           │
│  └────┬────┘          └────┬────┘           └──────┬──────┘           │
│       └──────────┬─────────┴───────────────────────┘                   │
│            ┌─────┴──────┐                                              │
│            │ Tunnel     │  Binary frames: [channel][flags][payload]    │
│            │ Client     │  Multiplexed over single WebSocket          │
│            └─────┬──────┘                                              │
└──────────────────┼──────────────────────────────────────────────────────┘
                   │ WSS /tunnel/{id}  (Bearer: worker_token)
                   ▼
┌──────────────────────────────────────────────────────────────────────────┐
│                     CF Worker / FastAPI Server                           │
│                                                                         │
│  SessionRuntime DO / TermHub                                            │
│  ├─ ch 0x00 (control) → open/resize/close lifecycle                    │
│  ├─ ch 0x01 (terminal) → broadcast_worker_frame() → browsers          │
│  ├─ ch 0x02 (tcp)      → raw relay (not broadcast)                     │
│  └─ ch 0x03 (http)     → broadcast as {_channel:"http"} → browsers    │
│                                                                         │
│  Browser WS: /ws/browser/{id}/term                                      │
│  ├─ Receives ch 0x01 as DLE/STX encoded term frames                   │
│  ├─ Receives ch 0x03 as DLE/STX encoded control frames                │
│  └─ Session/Operator view: xterm.js terminal                           │
│  └─ Inspect view: request list + detail pane                           │
└──────────────────────────────────────────────────────────────────────────┘
```

### Channel Multiplexing

All tunnel traffic flows over a single WebSocket connection using binary frames:

```
[1 byte: channel_id] [1 byte: flags] [N bytes: payload]
```

| Channel | Name | Payload | Used By |
|---------|------|---------|---------|
| `0x00` | Control | JSON (`open`, `resize`, `close`, `error`) | All modes |
| `0x01` | Terminal | Raw PTY bytes or log lines | `share`, `inspect` |
| `0x02` | TCP | Raw TCP bytes | `tunnel` |
| `0x03` | HTTP | Structured JSON (`http_req`, `http_res`) | `inspect` |

Flags: `0x00` = data, `0x01` = EOF (half-close).

Channels are independent — `uterm inspect` uses channels 0x01 (terminal log) and 0x03
(HTTP structured data) simultaneously on the same WebSocket.

### HTTP Inspection Protocol (Channel 0x03)

The `uterm inspect` command runs a local HTTP reverse proxy. For each proxied request:



## Continued
See [cf-do-architecture-part2.md](./cf-do-architecture-part2.md).
