# provide-uterm

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

Core shared package for the [uterm](../../README.md) platform. It
contains terminal I/O primitives, screen parsing, replay helpers, detection,
rendering, and small operator-facing utilities used by the split companion
packages.

## What's in this package

| Module | Purpose |
|--------|---------|
| `ansi.py`, `colors/`, `render/` | ANSI processing, color transforms, render helpers |
| `screen.py`, `detection/` | Screen cleanup, prompt parsing, semantic extraction |
| `telnet_session.py`, `line_editor.py` | Terminal session and local editing helpers |
| `replay/`, `session_logger.py` | Recording and replay utilities |
| Root package exports | Curated shared primitives such as `strip_ansi`, `normalize_colors`, `LineEditor`, and file loaders |

## Installation

```bash
python -m pip install 'provide-uterm[all]'
```

The published core package requires Python 3.11 or later. Its `all` extra
includes emulator, SSH and HTTP dependencies. For the server CLI and browser
assets, follow the [source quick start](../../README.md#quick-start).

## Split Packages

| Package | Owns |
|---------|--------|
| `provide-uterm` | Shared terminal primitives and root facade exports, plus `provide.uterm.bridge` (HijackableMixin, contracts, schemas) |
| `provide-uterm-server` | `provide.uterm.server` (incl. `provide.uterm.server.bridge`), `provide.uterm.gateway`, `provide.uterm.tunnel` |
| `provide-uterm-platform` | `provide.uterm.manager`, `provide.uterm.pty` |
| `provide-uterm-client` | Client-side session control and MCP tooling |

## Related Packages

The companion packages share the `provide.uterm` namespace. See the
[package ecosystem](../../README.md#package-ecosystem) for the workspace layout,
the [client guide](../provide-uterm-client/README.md) to query a server and
[screen history](../../docs/operations/recording-data-handling.md#screen-history)
to understand what Replay can display.

## License

AGPL-3.0-or-later. Copyright (c) 2025-2026 provide.io llc.
