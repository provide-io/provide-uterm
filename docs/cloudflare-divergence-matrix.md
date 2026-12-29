# Compare edge Workers

[Documentation](README.md) / [Hosted servers](protocol-matrix.md) / [Security controls](security-language-parity.md)

Both Workers use a Durable Object per session. A Worker can hibernate while
a WebSocket stays open, so clients must tolerate a fresh runtime on wake.
Start with the hosted comparison, then check the differences between Python
and TypeScript before moving a deployment. See [hibernation and resume](operations/cf-hibernate-resume-ux.md)
for recovery and [Worker security](cloudflare-security.md) for browser request checks.

Use the [scenario contract](../spec/session_lifecycle_security_scenarios.json)
with the [backend status labels](parity-labels.md) to interpret lifecycle
capabilities. Cases 3 and 4 cover shared [lease controls](protocol/sessions.md#hijack-control)
and the flags a client can expect in `hello`.

## Matrix

| Feature | Hosted FastAPI | Python Worker |
|---|---|---|
| Authentication | Multiple modes | JWT only |
| SSH gateway login and VNC | Available | No routes |
| Browser control | WebSocket leases | Same control frames |
| Per-user browser quotas and signed governance | Configurable | Explicit 501 response |
| Session creation | Session API | Use the Worker connection flow |
| Resume | In-process or configured store | Durable Object storage |
| Health | Version and feature details | Minimal service response |

### Find a contract

Select a case to see both behaviors, the rationale, implementation files and regression tests.

**Identity and permissions**

[1 Authentication modes](protocol/worker-cases.md#1-authentication-modes) · [2 Worker token requirements](protocol/worker-cases.md#2-worker-token-requirements) · [16 Guest API access](protocol/worker-cases.md#16-guest-api-access) · [19 Shell access](protocol/worker-cases.md#19-shell-access) · [22 Roles for session routes](protocol/worker-cases.md#22-roles-for-session-routes) · [23 Administrator email mapping](protocol/worker-cases.md#23-administrator-email-mapping) · [24 SSH gateway login](protocol/worker-cases.md#24-ssh-gateway-login) · [25 Revocation during use](protocol/worker-cases.md#25-revocation-during-use)

**Control and transport**

[3 WebSocket control](protocol/worker-cases.md#3-websocket-control) · [4 MCP and VNC flags](protocol/worker-cases.md#4-mcp-and-vnc-flags) · [5 Browser VNC relay](protocol/worker-cases.md#5-browser-vnc-relay) · [10 Hibernation and resume](protocol/worker-cases.md#10-hibernation-and-resume) · [11 Tunnel transport](protocol/worker-cases.md#11-tunnel-transport) · [21 Terminal socket refusal](protocol/worker-cases.md#21-terminal-socket-refusal)

**Sessions and recordings**

[12 Socket closure on deletion](protocol/worker-cases.md#12-socket-closure-on-deletion) · [13 Session creation](protocol/worker-cases.md#13-session-creation) · [14 Events and recordings after deletion](protocol/worker-cases.md#14-events-and-recordings-after-deletion) · [15 Bulk deletion filters](protocol/worker-cases.md#15-bulk-deletion-filters) · [17 Event watch timing](protocol/worker-cases.md#17-event-watch-timing) · [20 Missing session pages](protocol/worker-cases.md#20-missing-session-pages)

**Operations and limits**

[6 Browser quota](protocol/worker-cases.md#6-browser-quota) · [7 Governance](protocol/worker-cases.md#7-governance) · [8 Lifecycle capabilities](protocol/worker-cases.md#8-lifecycle-capabilities) · [9 Health response](protocol/worker-cases.md#9-health-response) · [18 Outbound hostname checks](protocol/worker-cases.md#18-outbound-hostname-checks) · [26 Request body limits](protocol/worker-cases.md#26-request-body-limits)

## The TypeScript Worker

| Behavior | Python Worker | TypeScript Worker |
|---|---|---|
| Default role in the bundled configuration | Operator | Viewer |
| REST acquire in open mode | Allowed | Refused with 409 |
| Registry unavailable during link resolution | 404 | 503 |
| Guest snapshot access | Session record only | Session record and snapshot |
| Fragmented multiplexed tunnel traffic | Unserved | Served |

**Access and control**

[T1 Lease ownership](protocol/worker-typescript.md#t1-lease-ownership) · [T3 Open mode](protocol/worker-typescript.md#t3-open-mode) · [T11 Default role](protocol/worker-typescript.md#t11-default-role) · [T33 Guest snapshots](protocol/worker-typescript.md#t33-guest-snapshots) · [T40 Cross-tenant session views](protocol/worker-typescript.md#t40-cross-tenant-session-views)

**Tunnels and pages**

[T27 Worker frame types](protocol/worker-typescript.md#t27-worker-frame-types) · [T28 Tunnel input mode](protocol/worker-typescript.md#t28-tunnel-input-mode) · [T29 Tunnel creation and token rotation](protocol/worker-typescript.md#t29-tunnel-creation-and-token-rotation) · [T31 Page methods and caching](protocol/worker-typescript.md#t31-page-methods-and-caching) · [T32 Link resolution during an outage](protocol/worker-typescript.md#t32-link-resolution-during-an-outage)

**Limits and recovery**

[T7 Browser message rate](protocol/worker-typescript.md#t7-browser-message-rate) · [T10 Unexpected errors](protocol/worker-typescript.md#t10-unexpected-errors) · [T12 Event page size](protocol/worker-typescript.md#t12-event-page-size) · [T25 Event patterns](protocol/worker-typescript.md#t25-event-patterns) · [T26 Invalid registry entries](protocol/worker-typescript.md#t26-invalid-registry-entries) · [T38 Image and recording limits](protocol/worker-typescript.md#t38-image-and-recording-limits)

## How to change this

Update the comparison, the relevant [Python](protocol/worker-cases.md) or
[TypeScript](protocol/worker-typescript.md) case and
corresponding test in the same commit. Preserve case identifiers so links
from other guides continue to work. Explain the reason for each difference
and keep regression coverage when two implementations converge.

Run the [Python Worker matrix checks](../packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py)
offline with in-memory SQLite and WebSocket stubs. The second command runs
the [TypeScript Worker tests](../packages/provide-uterm-ts/src/cloudflare/).

```bash
uv run --frozen --package provide-uterm-cloudflare --extra dev \
  pytest -q packages/provide-uterm-cloudflare/tests/test_edge_divergence_matrix.py
```

```bash
npm test --workspace packages/provide-uterm-ts -- src/cloudflare
```
