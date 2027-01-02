//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { renderCellRows, screenStateSuffix } from "../render/index.ts";
import { Screen, Stream } from "../vt/index.ts";
import { applyRendition } from "../vt/rendition.ts";

const ALT = new Set([47, 1047, 1049]);
const QUERY_MODES = new Set([1, 5, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 2004]);
const REPLAY = new Set([...QUERY_MODES, 9, 1016]);
const HOME = "\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[2J\x1b[H";

/** A worker preserves the original page across full-screen programs and
 * restores only recognized DEC modes, never arbitrary control strings. */
export class RepaintScreen extends Screen {
  readonly #private = new Set<number>();
  readonly #alternate = new Set<number>();
  #main: string | undefined;
  restoredPrimary = false;
  #flags: number | undefined;
  readonly #saved: number[] = [];
  #modify: number | undefined;

  override selectGraphicRendition(params: readonly number[]) {
    applyRendition(this.cursor, params, true);
  }

  /** Track the child stack, but set (never stack) the viewer's flags. */
  keyboard(body: string): string {
    const push = /^>([0-9]{0,2})$/.exec(body);
    const pop = /^<([0-9]{0,3})$/.exec(body);
    const set = /^=([0-9]{1,2})(?:;([123]))?$/.exec(body);
    const flags = this.#flags ?? 0;
    if (push && Number(push[1]) <= 31) {
      if (this.#saved.length === 32) this.#saved.shift();
      this.#saved.push(flags);
      this.#flags = Number(push[1]);
    } else if (pop) {
      const count = Number(pop[1]) || 1;
      this.#flags = this.#saved.at(-count) ?? 0;
      this.#saved.length = Math.max(0, this.#saved.length - count);
    } else if (set && Number(set[1]) <= 31) {
      const value = Number(set[1]);
      this.#flags = set[2] === "2" ? flags | value : set[2] === "3" ? flags & ~value : value;
    } else return "";
    return this.#keyboardMode();
  }
  get flags() {
    return this.#flags ?? 0;
  }

  /** DECRQM 1 = set, 2 = reset, 0 = unknown. */
  modeStatus(mode: number) {
    if (mode === 6) return this.originMode ? 1 : 2;
    if (mode === 7) return this.autowrap ? 1 : 2;
    if (mode === 25) return this.cursor.hidden ? 2 : 1;
    if (ALT.has(mode)) return this.#alternate.has(mode) ? 1 : 2;
    if (QUERY_MODES.has(mode)) return this.#private.has(mode) ? 1 : 2;
    return 0;
  }
  #keyboardMode() {
    return this.#flags === undefined ? "" : `\x1b[=${this.#flags}u`;
  }
  modifyKeys(body: string): string {
    const match = /^>4(?:;([012]))?$/.exec(body);
    if (!match) return "";
    this.#modify = Number(match[1] ?? 0);
    return this.#modifyMode();
  }
  #modifyMode() {
    return this.#modify === undefined ? "" : `\x1b[>4;${this.#modify}m`;
  }

  #page(charsets = true): string {
    return (
      renderCellRows((y, x) => this.peek(y, x), this.cols, this.rows).join("\r\n") +
      screenStateSuffix(this, { charsets })
    );
  }
  repaint(): string {
    const mode = [...this.#alternate].map((n) => `\x1b[?${n}h`).join("");
    const flags = [...this.#private].map((n) => `\x1b[?${n}h`).join("");
    return mode + HOME + this.#page(false) + flags + this.#keyboardMode() + this.#modifyMode();
  }
  override reset() {
    super.reset();
    this.restoredPrimary = false;
    this.#flags = undefined;
    this.#modify = undefined;
    this.#saved.length = 0;
    this.#private.clear();
    this.#alternate.clear();
    this.#main = undefined;
  }
  override setMode(mode: number, isPrivate: boolean) {
    if (isPrivate && REPLAY.has(mode)) this.#private.add(mode);
    if (isPrivate && ALT.has(mode)) {
      if (!this.#alternate.size) {
        this.restoredPrimary = false;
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
      this.restoredPrimary = true;
    }
  }
}
