# Shell Rendering

Render any image URL as ANSI truecolor art directly in the terminal using the built-in
`render` command. Static images display as a single frame; animated GIFs loop continuously
at the original frame rate. No external dependencies — the renderer runs entirely inside the
shell process.

**What you'll see:** First, a static rainbow PNG gradient is rendered as 24-bit ANSI color
art filling the terminal. Then a sequence of animated GIF loops is rendered in-terminal:
the color-wheel loop, a local cat-face loop, and a remote Giphy loop.

## Files

[Watch the edited walkthrough](https://uterm.io/demos/shell_render/) · [Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `browser.mp4` | Full browser recording |
| `browser_trim.mp4` | Highlight clip |
| [terminal.cast](terminal.cast) | Terminal session (asciinema) |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_shell_render.py)
