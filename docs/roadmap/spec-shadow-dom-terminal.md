# Terminal style isolation

**Proposal** · [Roadmap](README.md)

The [session element](../../packages/provide-uterm-frontend/src/session-element.ts)
uses a shadow root. The [terminal element](../../packages/provide-uterm-frontend/src/terminal-element.ts)
uses light DOM for xterm compatibility. Both are web components today.

The remaining design question is whether the terminal should load xterm and
theme styles inside its own shadow root. Compare embedding in styled host pages
and check keyboard focus, selection, clipboard controls and resizing before
changing that boundary.
