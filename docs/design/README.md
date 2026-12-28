# Feature designs

These proposals preserve alternatives and early API sketches. Start with the
implementation references when integrating uterm.

| Original proposal | Implementation reference |
| --- | --- |
| [Command approval](ard-command-approval-workflows.md) | [Pending requests](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/approvals.py) · [Restart behavior](../decisions/ard-fastapi-durability-posture.md) |
| [Multi-session fan-out](ard-multi-session-fanout.md) | [Backend support](../security-language-parity.md) · [Group authorization tests](../../packages/provide-uterm-server/tests/bridge/test_fanout_authz.py) |
| [Compliance recording](ard-session-audit-compliance-recording.md) | [Recording APIs](../operations/recording-store-parity.md) · [Retention](../operations/recording-data-handling.md) · [Audit log](../worm-audit.md) |

The earlier [presence](../archive/specs/ard-presence-collaboration-layer.md)
and [anomaly detection](../archive/specs/ard-realtime-anomaly-detection.md)
proposals were superseded. See [architecture decisions](../decisions/) for
accepted tradeoffs.
