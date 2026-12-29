# Run the Python command-line tools

[Build the checkout](../../README.md#quick-start) first. Run `uv run --no-sync uterm --help` from the repository root to list commands.

| Entry point | Purpose |
|-------------|---------|
| `uterm` | Terminal proxy, sharing, tunneling, inspection |
| `uterm server` | Hosted reference server with sessions, auth, UI (subcommand of `uterm`) |
| `uterm-mcp` | MCP server for AI agents |
| `uterm-manager` | Monitor workers and manage their lifecycle |

## `uterm` commands

| Command | Description |
|---------|-------------|
| `proxy HOST PORT` | Browser WS → telnet/SSH proxy |
| `listen WS_URL` | Telnet client → WebSocket |
| `gateway init DIR`, `gateway run` | [Sign in with a registered SSH key](ssh.md) |
| `ssh-key add\|list\|remove` | Manage registered SSH keys |
| `share [CMD]` | Share local terminal via tunnel |
| `tunnel PORT` | Forward TCP port via tunnel |
| `inspect PORT` | HTTP traffic inspection (add `--intercept` for pause/edit) |
| `watch` | TUI for watching HTTP tunnel traffic |
| `audit verify PATH` | [Verify an audit log](../worm-audit.md) |
| `server` | [Start the hosted server](../../README.md#quick-start) |

## Share a process or inspect traffic

Share terminals and inspect HTTP traffic through multiplexed binary tunnels.

```mermaid
graph LR
    subgraph "Tunnel Protocol (one WebSocket)"
        C0["0x00 Control"]
        C1["0x01 Terminal"]
        C2["0x02 TCP"]
        C3["0x03 HTTP"]
    end

    CLI["uterm share<br/>uterm inspect"] --> C0 & C1 & C2 & C3
    C0 & C1 & C2 & C3 --> Server["TermHub"]
    Server --> Browser["Browser UI"]
```

- **`uterm share`** — share your local terminal through the tunnel server
- **`uterm tunnel`** — forward a local TCP port through the tunnel
- **`uterm inspect`** — HTTP reverse proxy with live traffic inspection
- **`uterm inspect --intercept`** — pause requests, forward/drop/modify from the browser

See [HTTP Inspection & Interception](../inspect.md) for the full protocol reference.

### Inspect HTTP traffic with interception

```bash
uterm inspect 3000 --server https://your-server.example.com --intercept
```

## Connect an AI agent

The Python client provides `uterm-mcp`. Start with a viewer so you can check which sessions the agent can see before granting input permissions. [Configure a client](https://uterm.io/get-started/#agents) and [watch a denied takeover](https://uterm.io/?demo=mcp#recordings). See [tool support by runtime](../protocol/sessions.md#mcp-tools).

## Manage workers

Install `provide-uterm-platform[manager]` to run the [standalone worker manager](../../packages/provide-uterm-platform/src/provide/uterm/manager/cli.py). It accepts `--host`, `--port` and `--log-level`.

```bash
uterm-manager --host 127.0.0.1 --port 2272
```

The standalone manager monitors registered workers. To launch workers, build the manager with `create_manager_app` and a `worker_registry` that names your worker modules.

Set `UTERM_MANAGER_API_TOKEN` to require authentication. Without a token, the manager accepts local connections only and checks the host name. Browser requests must come from the same origin or an origin listed in `UTERM_CORS_ORIGINS`. Stopping the manager stops its workers.

[Watch a simulated fleet rollout](https://uterm.io/demos/fleet/).

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
