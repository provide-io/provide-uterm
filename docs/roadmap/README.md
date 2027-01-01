# uTerm roadmap

[Documentation](../README.md) · [Compare runtimes](../protocol-matrix.md) · [Worker differences](../cloudflare-divergence-matrix.md)

Reviewed 31 December 2026 against [the integrated code](https://github.com/provide-io/provide-uterm/tree/4050eda51). Proposals have no assigned version or delivery date. For a released version, consult its tag.

## Feature proposals

| What users would gain | What works today | Next decision |
|---|---|---|
| [Resume approval requests after a restart](feature-roadmap.md#command-approval-workflows) | The Python hub holds pending commands in memory. | Decide how to expire and reauthorize pending work on recovery. |
| [Find moments in long recordings](feature-roadmap.md#session-replay-and-annotation) | Replay, pattern detection and explicit annotations are available. | Decide how to generate chapters and optional summaries while respecting recording access and retention. |
| [Operate a fleet from one console](feature-roadmap.md#multi-session-fan-out) | All five hosted servers support group sends over REST and WebSocket. | Design a group view that shows permissions and results for each session. |

## Engineering proposals

Each row links to a design and the implementation to check before taking it up.

| Design | Current behavior | Remaining question |
|---|---|---|
| [Authorization caching](spec-authz-circuit-breaker.md) | Python [caches signing keys and limits refreshes](../../packages/provide-uterm-server/src/provide/uterm/server/jwks.py). | Would caching authorization decisions preserve revocation behavior? |
| [Client-side routing](spec-client-side-router.md) | The [app](../../packages/provide-uterm-app/src/App.tsx) renders the page selected by the server. [Query parameters](../../packages/provide-uterm-app/src/utils/urlState.ts) preserve view state. | Which transitions need a client router? |
| [Reconnect timing](spec-exponential-backoff.md) | The [browser control socket](../../packages/provide-uterm-frontend/src/hijack-websocket.ts) retries after 1, 2, 5, 10 and then 30 seconds. | Should clients randomize their delays and reset only after a stable connection? |
| [Graphical target policy](spec-graphical-target-hardening.md) | The [Go target model](../../packages/provide-uterm-go/graphical/target.go) already parses endpoints and certificate references. | Which trust, timeout and resource policies should be common to all connectors? |
| [Terminal isolation](spec-shadow-dom-terminal.md) | The [session component](../../packages/provide-uterm-frontend/src/session-element.ts) uses a shadow root. The [terminal element](../../packages/provide-uterm-frontend/src/terminal-element.ts) renders in light DOM. | Can the terminal isolate styles without breaking focus, selection or rendering? |
| [Tunnel creation limits](spec-tunnel-rate-limiting.md) | The [tunnel protocol](../protocol/tunnels.md) defines message sizes and registration behavior. | What request quotas should apply to tunnel creation across runtimes? |

## Completed or superseded

- **Node server parity.** TypeScript joins Python, Rust, Go and C# in the [live matrix](../../conformance/live/). See [mounted routes](../protocol/typescript.md#node-route-inventory) and [platform limits](typescript-port-roadmap.md#integrated-runtime-status). The TypeScript Worker is a separate target.
- **Browser test infrastructure.** The [Playwright suite](../../packages/provide-uterm/tests/playwright/) runs in [CI](../../.github/workflows/ci.yml). The [original proposal](spec-playwright-e2e.md) predates it.
- **Worker storage.** Both [Workers](../cloudflare-divergence-matrix.md) use per-session Durable Objects. The [KV-to-D1 proposal](spec-d1-migration.md) assumed a different architecture.

## Historical records

The [TypeScript implementation notes](typescript-port-roadmap.md), [July review](uterm-code-review-remediation.md) and [August risk review](uterm-risk-ranked-action-plan.md) preserve past decisions and test results. Their checklists describe those reviews. For verification of a new commit, follow the [test guide](../TESTING.md).
