# MCP Integration

provide-uterm exposes 28 tools via the Model Context Protocol (MCP), the standard
interface for AI agent tool use. An AI agent can create and manage sessions, acquire hijack
leases, broadcast commands to fleets, annotate events, inspect recordings, and more — all
through a single MCP server that any compatible agent can connect to.

**What you'll see:** The MCP server starts and exposes its tool listing. The demo walks
through key tools: reading session state, sending input via hijack, triggering a fan-out
broadcast, and querying recording entries. Everything an agent needs to orchestrate terminals
is available as a structured tool call.

## Files

[Watch the edited walkthrough](https://uterm.io/demos/mcp/) · [Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `browser.mp4` | Full browser recording |
| `browser_trim.mp4` | Highlight clip |
| [terminal.cast](terminal.cast) | Terminal session (asciinema) |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_mcp.py)
