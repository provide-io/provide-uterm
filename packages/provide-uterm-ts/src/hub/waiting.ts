//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The frames that wait for one browser, and how many may. */

/** How many characters may wait for one browser. */
export const MAX_WAITING_CHARS = 2 ** 20;
/** What a browser is closed with for which more waits, even without the output. */
export const CLOSE_TOO_SLOW = 1013;
export const TOO_SLOW = "reading too slowly";

/** A frame that waits. */
export interface Held<Frame> {
  frame: Frame;
  /** How long it is as it is sent. */
  chars: number;
  /** Whether it is terminal output, which the next screen makes up for. */
  output: boolean;
}

/** The frames that wait for one browser, in order, within {@link MAX_WAITING_CHARS}. */
export class Waiting<Frame> {
  #frames: Held<Frame>[] = [];
  #chars = 0;
  /** Whether output was dropped, for which the last screen is to be sent. */
  missed = false;

  /** How many characters wait. */
  get chars(): number {
    return this.#chars;
  }

  /** How many frames wait. */
  get length(): number {
    return this.#frames.length;
  }

  /** Let a frame wait. False if there is too much even without the output. */
  keep(held: Held<Frame>): boolean {
    if (held.output && this.missed) {
      return true;
    }
    this.#frames.push(held);
    this.#chars += held.chars;
    if (this.#chars <= MAX_WAITING_CHARS) {
      return true;
    }
    this.missed ||= this.forget(({ output }) => output);
    return this.#chars <= MAX_WAITING_CHARS;
  }

  /** Let these frames wait no longer. Whether there were any. */
  forget(which: (held: Held<Frame>) => boolean): boolean {
    const others = this.#frames.filter((held) => !which(held));
    const wereAny = others.length < this.#frames.length;
    this.#frames = others;
    this.#chars = others.reduce((sum, { chars }) => sum + chars, 0);
    return wereAny;
  }

  /** The frame that has waited longest, or nothing when none does. */
  take(): Frame | undefined {
    const held = this.#frames.shift();
    this.#chars -= held?.chars ?? 0;
    return held?.frame;
  }
}
