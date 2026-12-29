# Install the Python packages

For a local browser session, [build and run the 0.6.0 example](../../README.md#quick-start). For a library or service, choose the smallest package that covers your task. These commands describe package roles. Check the version available on your index before installing and keep companion packages on matching versions.

```bash
pip install provide-uterm                  # core only
pip install 'provide-uterm[emulator]'      # + pyte screen emulation
pip install 'provide-uterm-server[cli]'    # CLI tools (uterm, incl. `uterm server`)
pip install 'provide-uterm-server[server,cli]' # server and CLI dependencies
pip install 'provide-uterm-client[all]'    # client + MCP tools
```

**provide-uterm extras:**

| Extra | Installs | Required for |
|-------|----------|-------------|
| `[emulator]` | pyte, wcwidth, unicodedata2 | Screen state tracking |
| `[ssh]` | asyncssh | SSH transport |
| `[client]` | httpx2 | HTTP client |
| `[all]` | everything above | Full core feature set |

**provide-uterm-server extras:**

| Extra | Installs | Required for |
|-------|----------|-------------|
| `[server]` | fastapi, uvicorn, pyjwt, websockets | Reference server |
| `[cli]` | fastapi, uvicorn, websockets, textual, httpx2 | CLI tools |
| `[tunnel]` | httpx2, uvicorn, websockets, fastapi | Tunnel sharing |
| `[gateway]` | asyncssh, websockets | Telnet/SSH gateways |
| `[annotation]` | provide-uterm-annotation | Pattern detection and annotations |
| `[all]` | Everything above and emulator dependencies | Full server feature set |

## Troubleshooting older installations

The 0.5.6 server wheel omitted the browser assets. Installing extras cannot restore missing files. Use the source build above if you need that dashboard.

## Package ecosystem

[Rust crate](../../packages/provide-uterm-rust/README.md) · [Go module](../../packages/provide-uterm-go/README.md) · [C# library](../../packages/provide-uterm-csharp/README.md) · [TypeScript package](../../packages/provide-uterm-ts/README.md)

| Python and browser packages | Use |
|---|---|
| [provide-uterm](../../packages/provide-uterm/README.md) | Terminal emulation, protocols, detection, rendering and replay |
| [provide-uterm-server](../../packages/provide-uterm-server/) | FastAPI, CLI, tunnels and gateways |
| [provide-uterm-client](../../packages/provide-uterm-client/README.md) | HTTP and WebSocket clients, transports and MCP |
| [provide-uterm-platform](../../packages/provide-uterm-platform/) | PTY, PAM, login capture and fleet management |
| [provide-uterm-cloudflare](../../packages/provide-uterm-cloudflare/README.md) | Python Worker and Durable Objects |
| [provide-uterm-annotation](../../packages/provide-uterm-annotation/) | Session annotations |
| [provide-uterm-frontend](../../packages/provide-uterm-frontend/README.md) | Browser UI and xterm.js |
| [provide-uterm-app](../../packages/provide-uterm-app/) | React dashboard and session views |

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
