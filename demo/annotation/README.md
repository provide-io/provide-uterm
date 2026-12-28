# Annotations

Label terminal sessions with structured metadata. provide-uterm automatically detects 20
security and lifecycle patterns — privilege escalation, service restarts, config changes, and
more — and annotates them without any manual tagging. You can also post your own labels via
the API for custom audit markers.

**What you'll see:** The demo posts a series of annotations to a live session, then opens the
replay viewer to step through each labeled entry. Every annotation shows its event type,
timestamp, and any auto-detected pattern match.

## Files

[Watch the edited walkthrough](https://uterm.io/demos/annotation/) · [Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `browser.mp4` | Full browser recording |
| `browser_trim.mp4` | Highlight clip |
| [terminal.cast](terminal.cast) | Terminal session (asciinema) |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_annotation.py)
