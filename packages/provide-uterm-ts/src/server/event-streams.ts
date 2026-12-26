//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How many event streams and long polls each caller has open. */

import { identityOf } from "../auth/tenancy.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";

/** Those of one application. */
export class EventStreams {
  readonly #maxPerSubject: number;
  readonly #open = new Set<{ reader: string }>();

  constructor(maxPerSubject: number) {
    this.#maxPerSubject = maxPerSubject;
  }

  /** Count one more against its reader until it is let go of, or nothing when it has as many as it may. */
  open(principal: ServerPrincipal): (() => void) | undefined {
    const stream = { reader: identityOf(principal) };
    const held = [...this.#open].filter(({ reader }) => reader === stream.reader);
    if (held.length >= this.#maxPerSubject) {
      return undefined;
    }
    this.#open.add(stream);
    return () => void this.#open.delete(stream);
  }
}
