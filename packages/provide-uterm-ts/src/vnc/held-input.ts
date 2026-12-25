//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What somebody holds down on a console: a key or a button that went down and has not come up. */

const KEY_EVENT = 4;
const POINTER_EVENT = 5;

/** The RFB input that went to a console, as far as it is not over. */
export class HeldInput {
  /** The keys that are down, by the bytes that name them, in the order they went down. */
  readonly #keys = new Map<string, Uint8Array>();
  /** The last thing said of the pointer, while a button is down. */
  #pointer: Uint8Array | undefined;

  /** Whether anything is down. */
  get any(): boolean {
    return this.#keys.size > 0 || this.#pointer !== undefined;
  }

  /** Take in a whole client message that the console gets. */
  note(message: Uint8Array): void {
    if (message[0] === KEY_EVENT) {
      const name = message.slice(4);
      this.#keys.delete(name.join());
      if (message[1] !== 0) {
        this.#keys.set(name.join(), name);
      }
    } else if (message[0] === POINTER_EVENT) {
      this.#pointer = message[1] === 0 ? undefined : message.slice();
    }
  }

  /**
   * The messages that let go of all of it, after which nothing is down.
   *
   * The buttons first and where the pointer is, then the keys, the last one
   * first: a drag with Ctrl held must not end as one without.
   */
  release(): Uint8Array[] {
    const messages = [...this.#keys.values()].reverse().map((name) => Uint8Array.of(KEY_EVENT, 0, 0, 0, ...name));
    if (this.#pointer !== undefined) {
      messages.unshift(Uint8Array.of(POINTER_EVENT, 0, ...this.#pointer.slice(2)));
    }
    this.#keys.clear();
    this.#pointer = undefined;
    return messages;
  }
}
