# Session Replay

The [repository recorder](../../scripts/demos/record_replay.py) adds ten
annotations to a demo session and checks the recording API. The
[website walkthrough](https://uterm.io/demos/replay/) uses a different lab.
It shows btop in a live operator view, then steps through a separate gzip recording.

Replay can show only the screens that were saved. For streaming capture,
`recording.screen_interval_s` controls whether the Python server also takes
snapshots as output changes. See [recording settings](../../docs/operations/recording-data-handling.md#screen-history).

## Files

[Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `browser.mp4` | Full browser recording |
| `browser_trim.mp4` | Highlight clip |
| [terminal.cast](terminal.cast) | Terminal session (asciinema) |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_replay.py)
