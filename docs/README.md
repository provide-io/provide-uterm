# uterm documentation

[How a session works](../README.md#how-a-session-works) · [Start locally](../README.md#quick-start) · [Watch a demo](../demo/README.md) · [Troubleshoot a server](operations/runbook.md)

These guides describe the code on this branch. For an installed version, select its
release tag on GitHub. For the five hosted servers, see the
[development comparison](https://github.com/provide-io/provide-uterm/blob/14ed884e2117815255e49b303b88b991c61ce1e5/docs/protocol-matrix.md).

## Choose a task

| I want to… | Start here | Next step |
| --- | --- | --- |
| Connect a shell or remote host | [Terminal transports](../README.md#terminal-transports) | [Docker examples](../docker/README.md) |
| Share a terminal | [Roles and keyboard control](../README.md#session-control-bridge) | [Collaborative presence](../README.md#collaborative-presence-deckmux) |
| Open a remote desktop | [VNC connection and input diagrams](../README.md#remote-desktops-over-vnc) | [Desktop lab](../docker/vnc-lab/README.md) · [Recorded examples](../demo/vnc-lab/README.md) |
| Diagnose a missing Replay screen | [Screen history](operations/recording-data-handling.md#screen-history) | [Recording store contract](operations/recording-store-parity.md) |
| Forward a port or inspect traffic | [CLI commands](../README.md#cli-tools) | [HTTP inspection](inspect.md) |
| Automate a session | [Python client](../packages/provide-uterm-client/README.md) | [MCP demo](../demo/mcp/README.md) |
| Embed a terminal | [FastAPI mount](../README.md#embed-a-terminal-in-fastapi) | [Browser components](../packages/provide-uterm-frontend/README.md) |

## Choose a runtime

Check the [protocol matrix](protocol-matrix.md) and [access and VNC support](security-language-parity.md)
before choosing a backend. [Parity labels](parity-labels.md) explain the support levels.

- [Python core](../packages/provide-uterm/README.md), [Go](../packages/provide-uterm-go/README.md), [C#](../packages/provide-uterm-csharp/README.md) and [TypeScript](../packages/provide-uterm-ts/README.md)
- [Cloudflare deployment](../packages/provide-uterm-cloudflare/README.md), [edge differences](cloudflare-divergence-matrix.md), [access controls](cloudflare-security.md) and [resume after hibernation](operations/cf-hibernate-resume-ux.md)

## Operate a deployment

- **Monitor and respond.** Start with [service objectives](operations/slo.md), [the on-call runbook](operations/runbook.md) and [telemetry hooks](EXTENSIBILITY.md).
- **Manage recordings.** Review [sensitive data and retention](operations/recording-data-handling.md) and [audit log verification](worm-audit.md).
- **Report a security issue.** Follow the [disclosure policy](../SECURITY.md).
- **Prepare a release.** Follow the [release checklist](release-governance.md) and check the [changelog](../CHANGELOG.md).

## Build and test

- [Architecture](ARCHITECTURE.md) and [component diagrams](diagrams/)
- [Test setup](TESTING.md), [live conformance](../conformance/live/README.md), [fuzz testing](../conformance/fuzz/README.md) and [benchmarks](benchmarks/README.md)

## Design records and history

Use the matrix and operations guides above to check shipped behavior. These documents
explain decisions, proposals or earlier versions.

- **Design decisions** cover [recording](design/ard-session-audit-compliance-recording.md), [fan-out](design/ard-multi-session-fanout.md), [approval](design/ard-command-approval-workflows.md), [durability](decisions/ard-fastapi-durability-posture.md), [connection refusal](decisions/ard-websocket-auth-refusal.md), [startup](decisions/ard-startup-broadcast-window.md), [backpressure](decisions/ard-cloudflare-backpressure.md) and [conformance](decisions/ard-cross-backend-conformance-testing.md).
- **Proposals and plans** include the [feature roadmap](roadmap/feature-roadmap.md), [TypeScript roadmap](roadmap/typescript-port-roadmap.md), [specifications](roadmap/) and [implementation plans](superpowers/).
- **Engineering notes** include [process lifecycle](operations/process-tree-hijack-typing-note.md), [a TradeWars deployment design](operations/tradewars-xterm-wss-architecture.md), [deferred coverage](engineering/coverage-deferred.md), [file sizes](engineering/max-loc-debt.md) and [mutation triage](engineering/mutmut-survivors-triage.md).
- **Historical material** includes the [v0.4.0 review](security-considerations.md), [dated reports](reports/) and [archive](archive/README.md).
