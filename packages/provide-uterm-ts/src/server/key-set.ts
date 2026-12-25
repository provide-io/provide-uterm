//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The signing keys an issuer publishes, at `auth.jwt_jwks_url`.
 *
 * Port of the Python module `provide.uterm.server.jwks`. Anybody can make up a
 * key id, and tokens keep coming while an issuer is down: neither may have this
 * server ask the issuer again and again, or hold up whoever's key is known.
 */

import { causeWithoutUrl, type OutboundWay, sendChecked } from "../egress/index.ts";
import { type PublishedKey, publishedKey } from "../serverauth/index.ts";

/** How long a fetch may take, in seconds. */
const FETCH_TIMEOUT_S = 10;

/** How long the set is believed, and so how long a withdrawn key still verifies. */
const LIFESPAN_S = 300;

/** How long after a fetch an unknown key id does not cause another. */
const COOLDOWN_S = 30;

/** How long a failed fetch stands. */
const FAILURE_BACKOFF_S = 5;

/** The most keys kept from one set. */
const MAX_KEYS = 256;

/** Where the keys are, and how they are asked for. */
export interface KeySetOptions extends OutboundWay {
  url: string;
  /** Seconds on a clock that never goes back. */
  mono?: (() => number) | undefined;
}

export class KeySet {
  readonly #options: KeySetOptions;
  readonly #mono: () => number;
  #keys: readonly PublishedKey[] = [];
  #fetchedAt = Number.NEGATIVE_INFINITY;
  #failedAt = Number.NEGATIVE_INFINITY;
  /** The fetch that is under way: one, for whoever waits. */
  #fetching: Promise<void> | undefined;

  constructor(options: KeySetOptions) {
    this.#options = options;
    this.#mono = options.mono ?? (() => performance.now() / 1000);
  }

  /**
   * The key called `id`.
   *
   * @throws When the issuer publishes none of that name, or cannot be asked.
   */
  async key(id: string | undefined): Promise<PublishedKey> {
    const unknown = new Error(`Unable to find a signing key that matches: "${id ?? "None"}"`);
    // A token that names no key is no reason to ask the issuer.
    if (!id) {
      throw unknown;
    }
    let found = this.#known(id);
    if (found === undefined && !this.#within(this.#fetchedAt, COOLDOWN_S)) {
      if (this.#within(this.#failedAt, FAILURE_BACKOFF_S)) {
        throw new Error("the signing keys could not be fetched a moment ago");
      }
      this.#fetching ??= this.#fetch().finally(() => {
        this.#fetching = undefined;
      });
      await this.#fetching;
      found = this.#known(id);
    }
    if (found === undefined) {
      throw unknown;
    }
    return found;
  }

  #within(at: number, seconds: number): boolean {
    return this.#mono() - at < seconds;
  }

  #known(id: string): PublishedKey | undefined {
    return this.#within(this.#fetchedAt, LIFESPAN_S) ? this.#keys.find((key) => key.id === id) : undefined;
  }

  async #fetch(): Promise<void> {
    const { url, egressProxyUrl, resolve, dial, ca } = this.#options;
    try {
      const { status, body } = await sendChecked({
        method: "GET",
        url,
        timeoutS: FETCH_TIMEOUT_S,
        egressProxyUrl,
        resolve,
        dial,
        ca,
      });
      if (status !== 200) {
        throw new Error(`HTTP ${status}`);
      }
      this.#keys = keysIn(JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(body)));
    } catch (error) {
      this.#failedAt = this.#mono();
      const said = causeWithoutUrl(error, url);
      throw new Error(`the signing keys could not be fetched${said instanceof Error ? `: ${said.message}` : ""}`);
    }
    this.#fetchedAt = this.#mono();
  }
}

/**
 * The keys of a set that can be used.
 *
 * @throws When there is none, whatever the answer was.
 */
function keysIn(set: unknown): PublishedKey[] {
  const members = (set as { keys?: unknown } | null)?.keys;
  const keys = (Array.isArray(members) ? members : [])
    .map(publishedKey)
    .filter((key) => key !== undefined)
    .slice(0, MAX_KEYS);
  if (keys.length === 0) {
    throw new Error("the answer holds no usable key");
  }
  return keys;
}
