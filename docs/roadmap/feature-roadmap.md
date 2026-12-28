# Feature roadmap

This page separates shipped behavior from proposals. Use the
[protocol matrix](../protocol-matrix.md) and [parity labels](../parity-labels.md)
to check support on a particular backend. The [architecture guide](../ARCHITECTURE.md)
maps these features to packages.

## Command approval workflows

The Python [approval service](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/approvals.py)
can pause input pending a decision and buffer subsequent input. A durable
queue for pending decisions across process restarts remains a proposal.
See the [approval design](../design/ard-command-approval-workflows.md) and
[FastAPI durability decision](../decisions/ard-fastapi-durability-posture.md).

## Session replay and annotation

The [annotation package](../../packages/provide-uterm-annotation/) provides
pattern-based detection. A caller can mark a point in a recording using
`POST /api/sessions/{id}/annotate` or the
[`session_annotate` MCP tool](../../packages/provide-uterm-client/src/provide/uterm/ai/server_tools_session.py).
Automatic LLM summaries and generated chapters remain proposals. Review
[recording data handling](../operations/recording-data-handling.md) and
[store support](../operations/recording-store-parity.md) before enabling storage.

## Multi-session fan-out

The Python [fan-out controller](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/fanout/)
supports groups, parallel and sequential sends, and divergence reporting.
It exposes REST, WebSocket and MCP entry points. A dedicated fleet console
remains a proposal. Check [fan-out support](../protocol-matrix.md#multi-session-fan-out)
and [authorization differences](../security-language-parity.md#fan-out-authorization-and-governance)
before relying on policy enforcement across runtimes.

## Other implemented components

- [Prompt detection](../../packages/provide-uterm/src/provide/uterm/detection/) identifies prompts and extracts fields. The [behavioral audit interface](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/hub/ext.py) lets deployments supply a separate policy.
- [HTTP response headers](../protocol-matrix.md#security-headers) have strict and development settings.
- [Image rendering](../../packages/provide-uterm/src/provide/uterm/render/) converts images to terminal frames.
- [DeckMux](../protocol-matrix.md#deckmux-collaborative-presence) adds collaborative presence.
- [Inspect](../inspect.md) shows HTTP traffic and supports interception.

## Related plans and verification

- [TypeScript port roadmap](typescript-port-roadmap.md)
- [Design proposals](../design/README.md) and [architecture decisions](../decisions/README.md)
- [Test guide](../TESTING.md) and [cross-backend conformance](../decisions/ard-cross-backend-conformance-testing.md)
