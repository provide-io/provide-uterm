# FastAPI control-plane durability

**Accepted.** Run one active FastAPI control-plane process. Multiple workers
behind one address can disagree about who owns a terminal. A load balancer
cannot make their in-memory decisions consistent.

## What survives a restart?

| State in the reference server | Memory backend | SQLite backend |
| --- | --- | --- |
| Resume tokens | Lost | Persisted on disk |
| Registered SSH keys with gateways enabled | Lost | Persisted on disk |
| Pending command approvals and hijack leases | Lost | Lost |
| Tunnel tokens, webhook registrations and fan-out groups | Lost | Lost |
| Live arbitration and the running session registry | Lost | Lost |

A stored resume token does not recreate a terminal process. The SQLite library
also provides stores for other kinds of records. The [FastAPI server](../../packages/provide-uterm-server/src/provide/uterm/server/app/control_plane.py)
uses the resume-token store and, with gateways enabled, the registered key store.
An in-memory SQLite database cannot survive a restart. Recording storage has a
[separate lifecycle](../operations/recording-data-handling.md).

## Deployment check

Read the authenticated `GET /api/durability/capabilities` response. Compare
`control_plane_backend`, `durable_state` and `process_local_state` with your
requirements. Both configurations report `ha_safe: false`.

Cloudflare Durable Objects can [restore session state after hibernation](../operations/cf-hibernate-resume-ux.md).
Check the [backend differences](../cloudflare-divergence-matrix.md) before moving
a workload. Cloudflare does not implement the Python command approval gate.

## Why keep one active process?

Externalizing records alone leaves live socket ownership, lease changes and
approval callbacks coordinated by separate processes. Supporting failover would
require a consistency model for those operations and tests for competing owners
during recovery. Until then, expect in-flight work to be interrupted on restart.

[Factory capability report](../../packages/provide-uterm-server/src/provide/uterm/server/app/control_plane.py) ·
[Durability tests](../../packages/provide-uterm-server/tests/server/test_durability_capabilities.py)
