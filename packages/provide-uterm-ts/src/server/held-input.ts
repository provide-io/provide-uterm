//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the browsers whose last command waits for approval typed since.
 *
 * Until it is decided nothing more of theirs is delivered: it was typed on the
 * assumption that the command before it ran.
 */

import type { Connection } from "../hub/index.ts";

/** The browsers that wait, and what each has typed meanwhile. */
export class HeldInput {
  readonly #typed = new Map<Connection, string>();
  readonly #maxChars: number;

  constructor(maxChars: number) {
    this.#maxChars = maxChars;
  }

  /** Whether `ws` waits. */
  waits(ws: Connection): boolean {
    return this.#typed.has(ws);
  }

  /** From now on `ws` waits. One that waited already goes on, and nothing it typed is lost. */
  hold(ws: Connection): void {
    if (!this.waits(ws)) {
      this.#typed.set(ws, "");
    }
  }

  /** Keep what `ws`, which waits, typed. False when that would be too much, and then it is not kept. */
  keep(ws: Connection, data: string): boolean {
    const typed = (this.#typed.get(ws) as string) + data;
    if (typed.length > this.#maxChars) {
      return false;
    }
    this.#typed.set(ws, typed);
    return true;
  }

  /** What `ws` typed since, taken out. It still waits. Nothing when it has typed nothing, or left. */
  take(ws: Connection): string | undefined {
    const typed = this.#typed.get(ws);
    if (!typed) {
      return undefined;
    }
    this.#typed.set(ws, "");
    return typed;
  }

  /** `ws` waits no longer, and what it typed meanwhile is dropped. */
  free(ws: Connection): void {
    this.#typed.delete(ws);
  }
}
