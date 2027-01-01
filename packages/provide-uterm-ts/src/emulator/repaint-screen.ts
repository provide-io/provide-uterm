//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { renderCellRows, screenStateSuffix } from "../render/index.ts";
import { Screen, Stream } from "../vt/index.ts";

const ALT = new Set([47, 1047, 1049]);
const REPLAY = new Set([1, 9, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1016, 2004]);
const HOME = "\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[2J\x1b[H";

/** A worker preserves the original page across full-screen programs and
 * restores only recognized DEC modes, never arbitrary control strings. */
export class RepaintScreen extends Screen {
  readonly #private = new Set<number>();
  readonly #alternate = new Set<number>();
  #main: string | undefined;

  #page(charsets = true): string {
    return (
      renderCellRows((y, x) => this.peek(y, x), this.cols, this.rows).join("\r\n") +
      screenStateSuffix(this, { charsets })
    );
  }
  repaint(): string {
    const mode = [...this.#alternate].map((n) => `\x1b[?${n}h`).join("");
    const flags = [...this.#private].map((n) => `\x1b[?${n}h`).join("");
    return mode + HOME + this.#page(false) + flags;
  }
  override reset() {
    super.reset();
    this.#private.clear();
    this.#alternate.clear();
    this.#main = undefined;
  }
  override setMode(mode: number, isPrivate: boolean) {
    if (isPrivate && REPLAY.has(mode)) this.#private.add(mode);
    if (isPrivate && ALT.has(mode)) {
      if (!this.#alternate.size) {
        this.#main = this.#page();
        super.reset();
      }
      this.#alternate.add(mode);
    }
    super.setMode(mode, isPrivate);
  }
  override resetMode(mode: number, isPrivate: boolean) {
    super.resetMode(mode, isPrivate);
    if (!isPrivate) return;
    this.#private.delete(mode);
    if (this.#alternate.delete(mode) && !this.#alternate.size && this.#main !== undefined) {
      super.reset();
      new Stream(this, { decGraphics: true }).feed(this.#main);
      this.#main = undefined;
    }
  }
}
