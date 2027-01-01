//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { charWidth } from "../vt/width.ts";

/** The local embedding application decides what a key means. */
export type OverlayEvent =
  { readonly kind: "key"; readonly key: string } | { readonly kind: "pending" | "cancelled"; readonly key: null };

const pasteEnd = "\x1b[201~";

/** Single-use prompt owned by a local attachment. Never send its input to the PTY. */
export class LocalOverlay {
  #mode: "text" | "escape" | "sequence" | "string" | "paste" | "mouse" | "done" = "text";
  #prompt: string;
  #decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  #prefix = "";
  #count = 0;
  #escaped = false;

  constructor(prompt: string, cols: number) {
    if (!Number.isInteger(cols) || cols < 2 || cols > 2048) throw new RangeError("expected 2 to 2048 columns");
    if (typeof prompt !== "string" || prompt.length > 2 * cols || !/[^ ]/.test(prompt)) {
      throw new RangeError("expected a visible single-line prompt shorter than the terminal width");
    }
    let remaining = cols;
    for (const ch of prompt) {
      const width = charWidth(ch);
      if (width <= 0 || width >= remaining || (ch.length === 1 && ch >= "\ud800" && ch <= "\udfff")) {
        throw new RangeError("prompt contains an unsafe character or does not fit");
      }
      remaining -= width;
    }
    this.#prompt = prompt;
  }

  /** Draw on the local screen while the program's emulator keeps running. */
  draw(): string {
    if (this.#mode === "done") return "";
    return `\x1b7\x1b[H\x1b[0m\x1b[2K\x1b[7m${this.#prompt}\x1b[0m\x1b8`;
  }

  /** Abandon a prompt on disconnect or timeout. */
  cancel(): OverlayEvent {
    this.#mode = "done";
    return { kind: "cancelled", key: null };
  }

  /** Return the trusted current repaint once. Call in a finally block. */
  restore(screen: string): string {
    this.cancel();
    if (!this.#prompt) return "";
    this.#prompt = "";
    return screen;
  }

  /** Consume the entire read, including trailing input and split bracketed paste. */
  feed(data: Uint8Array): OverlayEvent {
    if (this.#mode === "done") return this.cancel();
    for (const b of data) {
      const result = this.#push(b);
      if (result) return result;
    }
    return { kind: "pending", key: null };
  }

  #push(b: number): OverlayEvent | undefined {
    switch (this.#mode) {
      case "text": {
        if (this.#count === 0 && b === 27) {
          this.#mode = "escape";
          break;
        }
        this.#count++;
        let ch: string;
        try {
          ch = this.#decoder.decode(Uint8Array.of(b), { stream: true });
        } catch {
          return this.cancel();
        }
        if (!ch) break;
        if (charWidth(ch) <= 0) return this.cancel();
        this.#mode = "done";
        return { kind: "key", key: ch };
      }
      case "escape": {
        const ch = String.fromCharCode(b);
        if (ch === "[" || ch === "O") {
          this.#mode = "sequence";
          this.#prefix = ch;
        } else if ("]PX^_".includes(ch)) this.#mode = "string";
        else return this.cancel();
        break;
      }
      case "sequence":
        if (b >= 0x40 && b <= 0x7e) {
          if (this.#prefix === "[200" && b === 126) this.#mode = "paste";
          else if (this.#prefix === "[" && b === 77) {
            this.#mode = "mouse";
            this.#count = 3;
          } else return this.cancel();
        } else if (this.#prefix.length < 5) this.#prefix += String.fromCharCode(b);
        break;
      case "string":
        if (b === 7 || (this.#escaped && b === 92)) return this.cancel();
        this.#escaped = b === 27;
        break;
      case "paste":
        this.#count = pasteEnd.charCodeAt(this.#count) === b ? this.#count + 1 : Number(b === 27);
        if (this.#count === pasteEnd.length) return this.cancel();
        break;
      case "mouse":
        if (--this.#count === 0) return this.cancel();
        break;
    }
    return undefined;
  }
}
