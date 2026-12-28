# Operating uterm

| Task | Start here | Related reference |
| --- | --- | --- |
| Check a deployment | [Service objectives](slo.md) | [Single-process limits and persistence](../decisions/ard-fastapi-durability-posture.md) |
| Respond to an incident | [Runbook](runbook.md) | [Telemetry hooks](../EXTENSIBILITY.md) |
| Investigate a missing Replay screen | [Screen history](recording-data-handling.md#screen-history) | [Recording API and storage](recording-store-parity.md) |
| Validate an audit log | [Audit verification](../worm-audit.md) | [Recording retention](recording-data-handling.md) |
| Diagnose a reconnect | [Cloudflare hibernation](cf-hibernate-resume-ux.md) | [Browser startup ordering](../decisions/ard-startup-broadcast-window.md) |
| Investigate a Go server stall | [Flight recorder and goroutine labels](go-diagnostics.md) | [Go quality gate](../../packages/provide-uterm-go/README.md#quality-gate) |
| Diagnose slow viewers | [Cloudflare flow control](../decisions/ard-cloudflare-backpressure.md) | [Backend differences](../cloudflare-divergence-matrix.md) |
| Inspect HTTP traffic | [Interception guide](../inspect.md) | [Recorded example](../../demo/http_inspect/README.md) |

## Implementation notes

- [Process trees and keyboard input](process-tree-hijack-typing-note.md)
- [TradeWars deployment design](tradewars-xterm-wss-architecture.md)

[Documentation by task](../README.md) · [Release checklist](../release-governance.md)
