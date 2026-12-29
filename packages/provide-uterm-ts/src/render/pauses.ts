//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Work that takes long, and lets others in between.
 *
 * The reference does it on a thread of its own. Here everybody shares one, so
 * the work stops now and then for whoever waits.
 */

/** How long a piece of the work may be, in milliseconds. */
const PIECE_MS = 10;

/** Called often. Waits only when the last pause is long enough ago. */
export type Pause = () => Promise<void> | undefined;

/** A {@link Pause} for one piece of work. */
export function pauses(now: () => number = () => performance.now()): Pause {
  let since = now();
  return () => {
    if (now() - since < PIECE_MS) {
      return undefined;
    }
    return new Promise((resolve) => {
      setTimeout(() => {
        since = now();
        resolve();
      }, 0);
    });
  };
}
