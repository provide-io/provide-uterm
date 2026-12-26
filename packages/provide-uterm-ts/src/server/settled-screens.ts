//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** When to take the screen of a session that changes, whether or not anybody looks. */

import { RECORDED_SCREEN_SETTLE_S } from "../defaults/index.ts";

/**
 * Says when a screen is owed to whoever keeps them.
 *
 * A repaint arrives as many chunks, and a screen for each would be a record of
 * halves. So one is owed once the output rests, or once an interval when it
 * never does, and no sooner than an interval after the last one.
 */
export class SettledScreens {
  readonly #intervalS: number;
  readonly #mono: () => number;
  /** When the output began that no screen holds yet. */
  #since: number | undefined;
  #lastOutputAt = 0;
  #lastTakenAt = Number.NEGATIVE_INFINITY;
  #last: string | undefined;

  /**
   * @param intervalS 0 for none at all.
   * @param mono Seconds that only go forward.
   */
  constructor(intervalS: number, mono: () => number) {
    this.#intervalS = intervalS;
    this.#mono = mono;
  }

  /** The session printed something. */
  noteOutput(): void {
    this.#lastOutputAt = this.#mono();
    this.#since ??= this.#lastOutputAt;
  }

  /** Whether a screen is to be taken now. */
  isDue(): boolean {
    const now = this.#mono();
    if (this.#intervalS === 0 || this.#since === undefined || now - this.#lastTakenAt < this.#intervalS) {
      return false;
    }
    return now - this.#lastOutputAt >= RECORDED_SCREEN_SETTLE_S || now - this.#since >= this.#intervalS;
  }

  /** None could be taken: another is owed an interval from now. */
  failed(): void {
    this.#lastTakenAt = this.#mono();
  }

  /** Whether `screen` is the last one kept, and so need not be kept again. */
  isKept(screen: string): boolean {
    if (screen !== this.#last) {
      return false;
    }
    this.#since = undefined;
    return true;
  }

  /** `screen` is kept, whoever asked for it. */
  kept(screen: string): void {
    this.#since = undefined;
    this.#lastTakenAt = this.#mono();
    this.#last = screen;
  }
}
