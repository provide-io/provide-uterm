# Tunnel Sharing

Share a terminal session via a secure URL backed by a Cloudflare Worker. Anyone with the
link can open it in their browser without installing anything — the session is proxied through
the Worker so no inbound port needs to be exposed on your machine.

**What you'll see:** A session is started and a tunnel URL is generated via a local
Cloudflare Worker (wrangler dev --local). The browser navigates to the tunneled URL and
connects to the live session, proving the Cloudflare path is fully operational end to end.

## Files

[Watch the edited walkthrough](https://uterm.io/demos/tunnel/) · [Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `control.mp4` | Operator/control browser perspective (can type) |
| `share.mp4` | Viewer/share browser perspective (read-only) |
| `control_trim.mp4` | Highlight clip |
| [terminal.cast](terminal.cast) | Terminal session (asciinema) |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_tunnel.py)
