//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the fleet registry says of one session, as its Durable Object holds it.
 *
 * Port of the reading half of `_ensure_entry` in
 * `provide.uterm.cloudflare.do.session_runtime.runtime`.
 *
 * The Worker writes the digests of a tunnel's tokens to the registry, and
 * writes nulls over them to revoke one. The object reads them again after
 * {@link ENTRY_TTL_S}, which is how long a revoked token goes on working here.
 */

import { isDescribed, isOutdated, readKvSession, type SessionMeta, type SessionRegistryKV } from "./registry.ts";
import { turnSettings } from "./turns.ts";
import { monotonicNow } from "./workerd.ts";

/** How long what the registry said is believed. */
export const ENTRY_TTL_S = 60;

/**
 * How long nothing is asked again after it said nothing.
 *
 * Short, because the registry takes a while to show a new session everywhere:
 * the agent of a tunnel that was made a moment ago comes back until it is let
 * in.
 */
export const MISSING_ENTRY_TTL_S = 5;

/** The digest a field holds, or nothing. */
function digest(value: unknown): string | undefined {
  return typeof value === "string" && value !== "" ? value : undefined;
}

/** A session's entry in the registry. */
export class SessionEntry {
  readonly #kv: SessionRegistryKV | undefined;
  #freshUntil = Number.NEGATIVE_INFINITY;

  workerTokenHash: string | undefined;
  shareTokenHash: string | undefined;
  controlTokenHash: string | undefined;
  issuedIp: string | undefined;
  expiresAt: number | undefined;
  presence = false;
  turns: Record<string, unknown> = {};
  /** What the session is, once the registry said. */
  meta: SessionMeta | undefined;
  /** The registry could not be asked, so whether it knows the session is open. */
  unreadable = false;

  constructor(kv: SessionRegistryKV | undefined) {
    this.#kv = kv;
  }

  /**
   * Read the entry again, if it is time to.
   *
   * An entry that is not there is a session that was deleted, and its tokens
   * end with it. One that cannot be read says nothing, and what was known last
   * stands. Neither does one that is from before the tokens were changed.
   *
   * @param credentialsAt When that was, in seconds since the epoch.
   */
  async refresh(workerId: string, credentialsAt = 0): Promise<void> {
    if (monotonicNow() < this.#freshUntil) {
      return;
    }
    const entry = await readKvSession(this.#kv, workerId).then(
      (found) => found ?? {},
      () => undefined,
    );
    if (entry === undefined || isOutdated(entry, credentialsAt)) {
      this.unreadable = true;
      this.#freshUntil = monotonicNow() + MISSING_ENTRY_TTL_S;
      return;
    }
    this.unreadable = false;
    this.#read(entry);
    // What a worker's connection left there says nothing of the session.
    this.#freshUntil = monotonicNow() + (this.meta === undefined ? MISSING_ENTRY_TTL_S : ENTRY_TTL_S);
  }

  /** Forget the tokens, which are about to be others or none, and ask again when next somebody comes. */
  forgetTokens(): void {
    this.#read({});
    this.unreadable = false;
    this.#freshUntil = Number.NEGATIVE_INFINITY;
  }

  #read(entry: Record<string, unknown>): void {
    this.workerTokenHash = digest(entry.worker_token_hash);
    this.shareTokenHash = digest(entry.share_token_hash);
    this.controlTokenHash = digest(entry.control_token_hash);
    this.issuedIp = digest(entry.issued_ip);
    this.expiresAt = typeof entry.expires_at === "number" ? entry.expires_at : undefined;
    const settings = turnSettings(entry);
    this.turns = typeof settings === "string" ? {} : settings;
    this.presence = this.turns.presence === true;
    if (isDescribed(entry)) {
      this.meta = entry;
    }
  }
}
