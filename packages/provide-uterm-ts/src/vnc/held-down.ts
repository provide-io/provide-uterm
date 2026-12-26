//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a client holds down at an RFB server, and how it is let go.
 *
 * Keys and buttons pass only with the lease, and so do their releases: whoever
 * held Ctrl when the lease ended cannot let it go any more, and the next one
 * would type with it.
 */

import { type ByteSink, KEY_EVENT, KEY_EVENT_BYTES, POINTER_EVENT, POINTER_EVENT_BYTES } from "./rfb-filter.ts";

/** The way to an RFB server, which remembers what went through as pressed and not as let go. */
export class HeldDown implements ByteSink {
  readonly #upstream: ByteSink;
  /** The keys, the first pressed first, each as the four bytes it is sent as. */
  readonly #keys = new Map<string, Uint8Array>();
  /** Where the pointer is, while a button is down. */
  #pointer: Uint8Array | undefined;

  constructor(upstream: ByteSink) {
    this.#upstream = upstream;
  }

  /** Whether there is anything to let go of. */
  get anything(): boolean {
    return this.#keys.size > 0 || this.#pointer !== undefined;
  }

  /** Pass on a message of the client's, which comes whole. */
  write(message: Uint8Array): Promise<void> {
    // Noted before it is written: a release is then behind what it releases.
    if (message[0] === KEY_EVENT && message.length === KEY_EVENT_BYTES + 1) {
      const key = message.slice(4);
      if (message[1] === 0) {
        this.#keys.delete(String(key));
      } else {
        this.#keys.set(String(key), key);
      }
    } else if (message[0] === POINTER_EVENT && message.length === POINTER_EVENT_BYTES + 1) {
      this.#pointer = message[1] === 0 ? undefined : message.slice(2);
    }
    return this.#upstream.write(message);
  }

  /** Release it all: the last key first, and the buttons where the pointer is. */
  async letGo(): Promise<void> {
    const releases = [...this.#keys.values()].reverse().map((key) => Uint8Array.of(KEY_EVENT, 0, 0, 0, ...key));
    if (this.#pointer !== undefined) {
      releases.push(Uint8Array.of(POINTER_EVENT, 0, ...this.#pointer));
    }
    this.#keys.clear();
    this.#pointer = undefined;
    // A server that is gone has let go of everything.
    await Promise.allSettled(releases.map((release) => this.#upstream.write(release)));
  }
}
