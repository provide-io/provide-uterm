# uterm documentation

[How a session works](../README.md#how-a-session-works) · [Start locally](../README.md#quick-start) · [Compare languages](protocol-matrix.md) · [Watch a demo](../demo/README.md) · [Troubleshoot a server](operations/runbook.md)

## Follow a session

[Explore six interactive diagrams and recordings](https://uterm.io/docs/walkthroughs/) or [download the illustrated 0.6.0 candidate guide](https://uterm.io/guides/uterm-0.6.0-candidate.pdf).

- [Open the dashboard](guides/dashboard.md), [share a keyboard](guides/sessions.md) or [review a recording](guides/recording.md).
- [Choose an SSH workflow](guides/ssh.md) or [trace a click through the VNC relay](guides/vnc.md).
- [Install the Python packages](guides/python.md), [use the CLI](guides/cli.md) or [embed a terminal](guides/integrate.md).

## Choose a runtime

The [feature comparison](protocol-matrix.md) covers the five hosted servers,
their client libraries and the separate edge Workers. For installation and
code examples, open the package for your language.

[Rust](../packages/provide-uterm-rust/README.md) · [Python](../packages/provide-uterm/README.md) · [Go](../packages/provide-uterm-go/README.md) · [C#](../packages/provide-uterm-csharp/README.md) · [TypeScript](../packages/provide-uterm-ts/README.md)

## Build an integration

| I want to… | Start here | Details |
|---|---|---|
| Connect a shell or remote host | [Terminal transports](../README.md#terminal-transports) | [Docker examples](../docker/README.md) |
| Open a remote desktop | [VNC connection and input diagrams](../README.md#remote-desktops-over-vnc) | [Desktop lab](../docker/vnc-lab/README.md) · [Recorded examples](../demo/vnc-lab/README.md) |
| Diagnose a missing Replay screen | [Screen history](operations/recording-data-handling.md#screen-history) | [Recording store contract](operations/recording-store-parity.md) |
| Embed a terminal | [FastAPI](../README.md#embed-a-terminal-in-fastapi) | [Browser components](../packages/provide-uterm-frontend/README.md) |
| Connect a client | [Client library](../packages/provide-uterm-client/README.md) | [Handshake and resume](protocol/sessions.md#client-behavior-contract) |
| Share control | [Presence and turns](protocol/sessions.md#deckmux-collaborative-presence) | [Leases](protocol/sessions.md#hijack-control) · [Group sends](protocol/sessions.md#multi-session-fan-out) |
| Connect over SSH | [Gateway login](protocol/sessions.md#logging-in-through-an-ssh-gateway) | [Encoding](protocol/sessions.md#hosted-ssh-terminal-encoding) · [Login capture](protocol/capture.md) |
| Inspect HTTP traffic | [Inspection guide](inspect.md) | [Tunnel frames](protocol/tunnels.md) · [Message limits](protocol/tunnels.md#input-limits-and-failure-behavior) |
| Automate terminal work | [CLI commands](../README.md#cli-tools) | [MCP tools](protocol/sessions.md#mcp-tools) · [Agent management](../README.md#agent-management) |

## Operate a deployment

The [operations index](operations/README.md) links to setup and incident response guides.

- **Access and policy** — [Security guide](security-considerations.md), [language differences](security-language-parity.md) and [program API keys](operations/runbook.md#logging-a-program-in-api-keys).
- **Observability** — [Health and telemetry](protocol/operations.md), [service objectives](operations/slo.md) and [incident response](operations/runbook.md).
- **Recording** — [Data handling](operations/recording-data-handling.md), [storage options](operations/recording-store-parity.md) and [audit integrity](worm-audit.md).
- **Edge Workers** — [Python and TypeScript differences](cloudflare-divergence-matrix.md), [security](cloudflare-security.md) and [hibernation](operations/cf-hibernate-resume-ux.md).
- **Restarts** — [FastAPI durability](decisions/ard-fastapi-durability-posture.md) and [Worker backpressure](decisions/ard-cloudflare-backpressure.md).

## Develop and verify

- [Architecture](ARCHITECTURE.md) · [Diagrams](diagrams/) · [Extensions](EXTENSIBILITY.md)
- [Testing guide](TESTING.md) · [Live interoperability](../conformance/live/README.md) · [Fuzz testing](../conformance/fuzz/README.md) · [Benchmarks](benchmarks/README.md) · [Parity terminology](parity-labels.md)
- [Release governance](release-governance.md) · [Changelog](../CHANGELOG.md) · [Security reporting](../SECURITY.md)

## Design history

- **Decisions** cover [SSH login](decisions/ard-ssh-gateway-login.md), [startup](decisions/ard-startup-broadcast-window.md), [connection refusal](decisions/ard-websocket-auth-refusal.md) and [conformance testing](decisions/ard-cross-backend-conformance-testing.md).
- **Design proposals** describe [recording](design/ard-session-audit-compliance-recording.md), [approval workflows](design/ard-command-approval-workflows.md) and [fan-out](design/ard-multi-session-fanout.md).
- **Engineering notes** track [file sizes](engineering/max-loc-debt.md), [coverage](engineering/coverage-deferred.md) and [mutation tests](engineering/mutmut-survivors-triage.md).
- **Planning and history** include the [roadmaps](roadmap/) and [reports](reports/). Check the [comparison](protocol-matrix.md) for implemented features.
