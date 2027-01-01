//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

interface GridTerminal {
  readonly options: { fontSize?: number };
  resize(cols: number, rows: number): void;
}

/** Viewer-only sizing. Neither panning nor zooming requests a remote PTY resize. */
export class TerminalViewport {
  private grid?: { cols: number; rows: number };
  private scale = 1;
  private host: HTMLElement | undefined;
  private restore: (() => void) | undefined;

  constructor(private readonly refit: () => void) {}

  /** Keep the same logical grid independently of the space available to this element. */
  setGrid(cols: number, rows: number): void {
    if (!Number.isInteger(cols) || cols < 2 || cols > 512 ||
        !Number.isInteger(rows) || rows < 1 || rows > 256) {
      throw new RangeError("Expected 2–512 columns and 1–256 rows");
    }
    this.grid = { cols, rows };
    this.refit();
  }

  /** Return control of the terminal dimensions to the container. */
  fitContainer(): void {
    delete this.grid;
    this.scale = 1;
    this.refit();
  }

  get zoom(): number {
    return this.scale;
  }

  set zoom(scale: number) {
    if (!this.grid) throw new Error("Set a fixed grid before zooming");
    if (!Number.isFinite(scale) || scale < 0.5 || scale > 4) {
      throw new RangeError("Expected a zoom factor between 0.5 and 4");
    }
    this.scale = scale;
    this.refit();
  }

  /** Move the local scrollport by CSS pixels. The terminal never receives a key. */
  panBy(dx: number, dy: number): void {
    if (!Number.isFinite(dx) || !Number.isFinite(dy)) throw new RangeError("Expected finite pixel offsets");
    if (this.host) {
      this.host.scrollLeft += dx;
      this.host.scrollTop += dy;
    }
  }

  /** @internal */
  detach(): void {
    this.restore?.();
    this.host = undefined;
    this.restore = undefined;
  }

  /** @internal Return true if this viewport handled the resize instead of FitAddon. */
  apply(host: HTMLElement, terminal: GridTerminal, baseSize: number): boolean {
    if (!this.grid) {
      this.detach();
      return false;
    }
    if (!this.host) {
      const overflow = host.style.overflow;
      const xterm = host.querySelector<HTMLElement>(".xterm");
      const width = xterm?.style.width ?? "";
      const height = xterm?.style.height ?? "";
      this.host = host;
      host.style.overflow = "auto";
      this.restore = () => {
        host.scrollLeft = host.scrollTop = 0;
        host.style.overflow = overflow;
        if (xterm) Object.assign(xterm.style, { width, height });
        terminal.options.fontSize = baseSize;
      };
    }
    const pixels = Math.round(baseSize * this.scale);
    if (terminal.options.fontSize !== pixels) terminal.options.fontSize = pixels;
    terminal.resize(this.grid.cols, this.grid.rows);
    // Read the painted cells after xterm has measured fonts and device pixels.
    // Size the inner element only. The observed scrollport stays at the host size.
    const screen = host.querySelector<HTMLElement>(".xterm-screen");
    const xterm = host.querySelector<HTMLElement>(".xterm");
    if (screen && xterm) {
      xterm.style.width = `${screen.offsetWidth}px`;
      xterm.style.height = `${screen.offsetHeight}px`;
    }
    return true;
  }
}
