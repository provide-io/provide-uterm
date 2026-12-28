# Node Extensibility: Gating & Telemetry API

These hooks belong to the Python [server configuration](../packages/provide-uterm-server/src/provide/uterm/server/config_schema.py)
and [agent manager](../packages/provide-uterm-platform/src/provide/uterm/manager/config.py).
Treat webhook receivers as sensitive data processors. See [recording data handling](operations/recording-data-handling.md)
and [audit verification](worm-audit.md) for separate persistence controls.

## 1. Node Discovery (Heartbeat)

With `governance.discovery_provider = "webhook"` and `registry_webhook_url`
set under `[governance]`, the [discovery provider](../packages/provide-uterm-server/src/provide/uterm/server/discovery.py)
posts node status every `registry_webhook_interval_s` seconds (default 60).
The optional `registry_webhook_secret` is sent as a bearer token.

**Payload:**
```json
{
  "node_id": "string",
  "active_sessions": 0,
  "worker_count": 0,
  "timestamp": 1713634000.0
}
```

## 2. Terminal Input Gating (Policy Gate)

If `governance.policy_webhook_url` is configured, the hub installs [input and fan-out policy gates](../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/ext.py).
Input data passes through the built-in redactor before delivery. Fan-out
sends `command` and `group_id` in place of `action` and `data`. Return HTTP 200
with an action of `allow`, `deny` or `hold`. Input also accepts a boolean
`allow` field. Both gates deny on errors or non-200 responses.

**Payload:**
```json
{
  "worker_id": "string",
  "client_id": "string",
  "role": "string",
  "action": "input",
  "data": "ls",
  "metadata": {
    "principal": {}
  }
}
```

**Expected Response:**
```json
{
  "action": "allow"
}
```

## 3. Agent Spawn Gating (Supervisor Tier)

If `spawn_policy_webhook_url` in the manager configuration is configured, the Supervisor tier will consult the webhook before spawning any new bot process.

**Payload:**
```json
{
  "agent_id": "string",
  "config_path": "path/to/config.yaml",
  "raw_config": {}
}
```

**Expected Response:**
```json
{
  "allow": true
}
```

The [spawn gate](../packages/provide-uterm-platform/src/provide/uterm/manager/ext.py)
sends the raw configuration. Keep secrets out of its logs. A configured
`spawn_policy_webhook_secret` signs the request in `X-Signature`. A timeout
or non-200 response denies the spawn.

## 4. Pluggable Authorization

If `governance.authz_webhook_url` is configured, the [authorization provider](../packages/provide-uterm-server/src/provide/uterm/server/authorization.py)
delegates policy decisions. With `authz_webhook_secret` set, the provider
signs requests and expects `X-Uterm-Signature` and `X-Uterm-Timestamp` on responses.
Capability enumeration sends `subject_id` and `action: "capabilities"`
and expects a `capabilities` array. A session read uses the following shape.

**Payload:**
```json
{
  "principal": {
    "subject_id": "string",
    "roles": [],
    "scopes": [],
    "claims": {}
  },
  "action": "session.read",
  "context": {
    "session_id": "string"
  }
}
```

**Expected Response:**
```json
{
  "allow": true
}
```

## 5. Standardized Telemetry (DAS)

The Python hub and manager use Domain-Action-Status (DAS) event names. Hub telemetry webhook names omit the `terminal.` prefix.

**Standard Event List:**
- `terminal.session.registered`
- `terminal.session.disconnected`
- `terminal.hijack.acquired`
- `terminal.hijack.released`
- `terminal.hijack.expired`
- `terminal.ratelimit.triggered`
- `terminal.agent.spawned`
- `terminal.agent.exited`
- `terminal.agent.killed`

## 6. Raw Byte Tapping for Session Observers

For any transport session that supports ``add_watch`` (`TelnetSession`, `WebSocketSession`, and derived classes), wire bytes are available through one hook:

```python
from provide.uterm.telnet_session import connect_telnet

session = await connect_telnet("twgs.example.com", 2300)
buf: list[bytes] = []
session.add_watch(lambda _state, raw: buf.append(raw))
```

Use ``session.add_watch`` when you need colors/escape-sequences/cp437 bytes for replay, telemetry, or screen snapshots. Use ``snapshot()`` / ``ansi_screen()`` for parsed display state.

If you see advice to monkey-patch the emulator in older consumer code, this is the replacement path.
