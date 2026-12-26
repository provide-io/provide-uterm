//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Resume tokens in the control plane, for a server whose control plane is on disk.
 *
 * Port of `ControlPlaneResumeStore` of the Python module
 * `provide.uterm.server.bridge.hub.resume`.
 */

import { randomBytes } from "node:crypto";
import { type ControlPlane, type ResumeTokenRecord, type Transaction, transact } from "../controlplane/index.ts";
import { type BrowserRole, RESUME_TTL_S, type ResumeSession, type ResumeTokenStore } from "../hub/index.ts";

/** Bytes of randomness in a token. */
const TOKEN_BYTES = 32;

/** Tokens that are kept in `plane`. */
export class ControlPlaneResumeStore implements ResumeTokenStore {
  readonly #plane: ControlPlane;
  readonly #now: () => number;

  /** @param now Wall-clock seconds, which are the same after a restart. */
  constructor(plane: ControlPlane, now: () => number) {
    this.#plane = plane;
    this.#now = now;
  }

  async create(workerId: string, role: BrowserRole, holder?: string): Promise<string> {
    const tokenValue = randomBytes(TOKEN_BYTES).toString("hex");
    const createdAt = this.#now();
    const record = { tokenValue, sessionId: workerId, role, createdAt, expiresAt: createdAt + RESUME_TTL_S, holder };
    await transact(this.#plane, (tx) => tx.tokens.createResumeToken(record));
    return tokenValue;
  }

  async get(token: string): Promise<ResumeSession | undefined> {
    return transact(this.#plane, (tx) => this.#good(tx, token));
  }

  async consume(token: string): Promise<ResumeSession | undefined> {
    return transact(this.#plane, async (tx) => {
      const session = await this.#good(tx, token);
      await tx.tokens.revokeResumeToken(token, this.#now());
      return session;
    });
  }

  async markHijackOwner(token: string): Promise<void> {
    await transact(this.#plane, async (tx) => {
      const record = await tx.tokens.getResumeToken(token);
      if (record !== undefined) {
        await tx.tokens.createResumeToken({ ...record, wasHijackOwner: true });
      }
    });
  }

  async revoke(token: string): Promise<void> {
    await transact(this.#plane, (tx) => tx.tokens.revokeResumeToken(token, this.#now()));
  }

  /** The session of a token that is still good. */
  async #good(tx: Transaction, token: string): Promise<ResumeSession | undefined> {
    const record = await tx.tokens.getResumeToken(token);
    return record === undefined || this.#now() > record.expiresAt ? undefined : sessionOf(record);
  }
}

function sessionOf(record: ResumeTokenRecord): ResumeSession {
  return {
    token: record.tokenValue,
    workerId: record.sessionId,
    // Only this program's own roles are ever written.
    role: record.role as BrowserRole,
    expiresAt: record.expiresAt,
    createdAt: record.createdAt,
    holder: record.holder,
    wasHijackOwner: record.wasHijackOwner ?? false,
  };
}
