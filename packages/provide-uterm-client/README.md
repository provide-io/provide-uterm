<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# provide-uterm-client

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

Async HTTP and WebSocket client library for the uterm control plane.
Provides `HijackClient` for REST-based session and hijack management, plus
inline WebSocket clients (`AsyncInlineWebSocketClient`,
`SyncInlineWebSocketClient`) for real-time terminal data streams. REST methods
return `(ok, body)`. Check `ok` before reading the response. The body can be a
list, an object or an error response.

## Installation

```bash
python -m pip install 'provide-uterm-client[http,websocket]'
```

This installs the released client for Python 3.11 or later. The methods below
describe this checkout. For an installed version, consult its release tag.

## List sessions on the local server

Start the [Python quick start](../../README.md#quick-start) and leave it running.
Save this as `list_sessions.py` and run `uv run --frozen python list_sessions.py`
from the repository root in another terminal. The example uses the default local
credential file and lists the first page of sessions without taking control.
Keep the credential private and use it only with that loopback server.

```python
import asyncio
from pathlib import Path

from provide.uterm.client import HijackClient


async def main():
    token = (Path.home() / ".cache/uterm/dev_token").read_text().strip()
    headers = {"Authorization": f"Bearer {token}"}
    async with HijackClient("http://127.0.0.1:27780", headers=headers) as client:
        ok, sessions = await client.list_sessions()
        if not ok:
            raise SystemExit("Could not list sessions. Check the server and token.")
        for session in sessions:
            print(session["display_name"], session["lifecycle_state"])


asyncio.run(main())
```

With the default configuration, look for a demo shell in the `running` state.

## HijackClient API

| Method | Description |
|---|---|
| `acquire(worker_id, *, owner, lease_s)` | Acquire a lease-based hijack session |
| `heartbeat(worker_id, hijack_id, *, lease_s)` | Extend a hijack lease |
| `send(worker_id, hijack_id, *, keys, ...)` | Send input with optional prompt guard |
| `snapshot(worker_id, hijack_id, *, wait_ms)` | Read terminal snapshot |
| `events(worker_id, hijack_id, *, after_seq)` | Read event log |
| `step(worker_id, hijack_id)` | Single-step the worker loop |
| `release(worker_id, hijack_id)` | Release hijack, resume automation |
| `list_sessions()` | List the first page of visible sessions |
| `get_session(session_id)` | Get session details |
| `session_snapshot(session_id)` | Get session terminal snapshot |
| `watch_session_events(session_id, ...)` | Long-poll session event stream |
| `quick_connect(connector_type, ...)` | Create an ephemeral session |
| `health()` | Server health check |

To take keyboard control, use a worker ID and an account with permission to
[acquire a lease](../../README.md#session-control-bridge). Pass the returned
`hijack_id` to subsequent operations. Release it in a `finally` block so that
a failed operation does not leave the worker paused until expiry.

## Key modules

- `provide.uterm.client.hijack` -- `HijackClient` async REST client
- `provide.uterm.client.control_ws` -- `AsyncInlineWebSocketClient`, `SyncInlineWebSocketClient`, `LogicalFrameDecoder`
- `provide.uterm.client.mcp_tools` -- helpers used by the bundled `provide.uterm.ai` tools

## Links

- [MCP demo](../../demo/mcp/README.md) · [Transport options](../../README.md#terminal-transports)
