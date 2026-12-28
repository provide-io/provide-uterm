# uterm demo recordings

[Browse the walkthroughs](https://uterm.io/demos/) or [try a local server](../README.md#quick-start).
Each folder describes the recorder and lists its outputs. The repository includes
terminal casts and screenshots where available. MP4 filenames refer to generated
files. The [demo asset release](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)
hosts the video bundle separately. The website also publishes edited walkthroughs
and additional lab runs.

Run a single demo:
```bash
uv run python -m scripts.demos.record_pty
```

Run all demos and assemble the super reel:
```bash
uv run python -m scripts.demos.reel
```

---

## Demos

| Feature | What it shows | Directory |
|---------|--------------|-----------|
| [PTY Sessions](pty/README.md) | Local pseudo-terminal served live in the browser | `pty/` |
| [Shell Rendering](shell_render/README.md) | Any image URL rendered as ANSI truecolor art | `shell_render/` |
| [Session Recording](recording/README.md) | Compare how Python, Go and C# store a scripted sequence of snapshots | `recording/` |
| [Session Replay](replay/README.md) | Scrub through recorded sessions in the browser | `replay/` |
| [Annotations](annotation/README.md) | Label sessions with metadata; auto-detect 20 security patterns | `annotation/` |
| [SSH Connector](ssh/README.md) | Read scripted output from a local SSH server | `ssh/` |
| [Telnet Connector](telnet/README.md) | Legacy telnet sessions with full terminal emulation | `telnet/` |
| [Tunnel Sharing](tunnel/README.md) | Share sessions via bearer-token control/share URLs (no inbound port needed) | `tunnel/` |
| [HTTP Inspection](http_inspect/README.md) | Intercept and inspect HTTP traffic in real time | `http_inspect/` |
| [MCP Integration](mcp/README.md) | 28 AI agent tools via Model Context Protocol | `mcp/` |
| [Session Hijack](hijack/README.md) | Viewer watches while operator takes exclusive control | `hijack/` |
| [DeckMux Presence](deckmux/README.md) | Multiple operators share a session with live cursors | `deckmux/` |
| [Fleet Management](fleet/README.md) | Compare simulated rollout outcomes across nine workers | `fleet/` |
| [Fan-out Broadcast](fanout/README.md) | Inspect simulated configuration results by session | `fanout/` |
| [VNC Lab](vnc-lab/README.md) | Docker VNC desktop + Chromium; noVNC web console to example.com | `vnc-lab/` |
| [Terminal Grid](demo_grid/README.md) | 9 live terminals in a 3x3 grid, all running simultaneously | `demo_grid/` |
