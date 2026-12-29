//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Resume tokens: what a browser that lost its connection comes back with.
 *
 * Port of the Python module `provide.uterm.server.bridge.hub.resume` and of
 * the hub's detach latches.
 *
 * A token is good once and belongs to one connection. Whether that connection
 * held the hijack is written onto it when the connection ends, by the task that
 * ends it, and a browser that comes back at once may be served before that. So
 * a token is latched until its connection has gone, and whoever presents it
 * waits for the latch: read too early, it would say "held nothing" and the
 * operator would silently return as a spectator.
 *
 * It also says whom it was given to. Whoever shows it is compared with that by
 * the one who serves them.
 */

import type { BrowserRole, Connection } from "./models.ts";

/** How long a token stays good, in seconds. */
export const RESUME_TTL_S = 300;

/** How long whoever presents a token waits for the connection that held it, in seconds. */
export const RESUME_DETACH_TIMEOUT_S = 5;

/** Bytes of randomness in a token. */
const TOKEN_BYTES = 32;

/** A token nobody can guess. */
function newToken(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(TOKEN_BYTES));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** What is kept for a connection that may come back. */
export interface ResumeSession {
  token: string;
  workerId: string;
  role: BrowserRole;
  /** Monotonic seconds after which it is no longer good. */
  expiresAt: number;
  /** Wall-clock seconds at which it was made, to be compared with the session's own. */
  createdAt: number;
  /** Whom it was given to, if the server knows them. */
  holder?: string | undefined;
  /** Whether the connection held the hijack when it ended. */
  wasHijackOwner: boolean;
}

/** A connection that is given a token, and whose it is. */
export interface TokenBearer extends Connection {
  readonly holder?: string | undefined;
}

/** Where tokens are kept. */
export interface ResumeTokenStore {
  create(workerId: string, role: BrowserRole, holder?: string): Promise<string>;
  /** Look at a token without using it up. */
  get(token: string): Promise<ResumeSession | undefined>;
  /** Use a token up. Only one caller ever gets the session. */
  consume(token: string): Promise<ResumeSession | undefined>;
  /** Note that the connection held the hijack when it ended. */
  markHijackOwner(token: string): Promise<void>;
  revoke(token: string): Promise<void>;
}

/** Clocks and lifetime of an {@link InMemoryResumeStore}. */
export interface InMemoryResumeStoreOptions {
  ttlS?: number | undefined;
  /** Monotonic seconds. */
  now: () => number;
  /** Wall-clock seconds. */
  wallNow: () => number;
}

/** Tokens kept in this process. */
export class InMemoryResumeStore implements ResumeTokenStore {
  /** In the order they were made, which is the order they expire in. */
  readonly #sessions = new Map<string, ResumeSession>();
  readonly #ttlS: number;
  readonly #now: () => number;
  readonly #wallNow: () => number;

  constructor(options: InMemoryResumeStoreOptions) {
    this.#ttlS = options.ttlS ?? RESUME_TTL_S;
    this.#now = options.now;
    this.#wallNow = options.wallNow;
  }

  /** How many tokens are held, expired ones that nobody asked about included. */
  get size(): number {
    return this.#sessions.size;
  }

  async create(workerId: string, role: BrowserRole, holder?: string): Promise<string> {
    this.#dropExpired();
    const token = newToken();
    this.#sessions.set(token, {
      token,
      workerId,
      role,
      expiresAt: this.#now() + this.#ttlS,
      createdAt: this.#wallNow(),
      holder,
      wasHijackOwner: false,
    });
    return token;
  }

  async get(token: string): Promise<ResumeSession | undefined> {
    this.#dropExpired();
    const session = this.#sessions.get(token);
    return session === undefined ? undefined : { ...session };
  }

  async consume(token: string): Promise<ResumeSession | undefined> {
    this.#dropExpired();
    const session = this.#sessions.get(token);
    this.#sessions.delete(token);
    return session;
  }

  async markHijackOwner(token: string): Promise<void> {
    const session = this.#sessions.get(token);
    if (session !== undefined) {
      session.wasHijackOwner = true;
    }
  }

  async revoke(token: string): Promise<void> {
    this.#sessions.delete(token);
  }

  #dropExpired(): void {
    const now = this.#now();
    for (const session of this.#sessions.values()) {
      if (now <= session.expiresAt) {
        return;
      }
      this.#sessions.delete(session.token);
    }
  }
}

/** A token's connection has gone, and says so once. */
interface Latch {
  readonly gone: Promise<void>;
  release(): void;
}

function newLatch(): Latch {
  // Assigned before the constructor returns: the executor runs at once.
  let release!: () => void;
  const gone = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { gone, release };
}

/** Which connection holds which token, over any {@link ResumeTokenStore}. */
export class ResumeTokens {
  readonly store: ResumeTokenStore;
  readonly #detachTimeoutS: number;
  readonly #tokenOf = new Map<Connection, string>();
  readonly #latches = new Map<string, Latch>();

  constructor(store: ResumeTokenStore, options: { detachTimeoutS?: number | undefined } = {}) {
    this.store = store;
    this.#detachTimeoutS = options.detachTimeoutS ?? RESUME_DETACH_TIMEOUT_S;
  }

  /** Make a token for `ws`, which holds it until {@link release}. */
  async issue(workerId: string, role: BrowserRole, ws: TokenBearer): Promise<string> {
    const token = await this.store.create(workerId, role, ws.holder);
    this.bind(ws, token);
    return token;
  }

  /** Give `ws` a token that was made already, in place of the one it had. */
  bind(ws: Connection, token: string): void {
    this.#unlatch(this.#tokenOf.get(ws));
    this.#tokenOf.set(ws, token);
    this.#latches.set(token, newLatch());
  }

  /**
   * `ws` has gone. Its token stays good, and says what `ws` held.
   *
   * The latch opens after that is written, and also when it could not be.
   */
  async release(ws: Connection, heldHijack: boolean): Promise<void> {
    const token = this.#tokenOf.get(ws);
    this.#tokenOf.delete(ws);
    try {
      if (token !== undefined && heldHijack) {
        await this.store.markHijackOwner(token);
      }
    } finally {
      this.#unlatch(token);
    }
  }

  /**
   * Wait until the connection that held `token` has gone.
   *
   * False when it did not go in time. The caller goes on either way, with what
   * the store says: the bound is there so that nobody waits for good.
   */
  async ready(token: string, ws: Connection): Promise<boolean> {
    const latch = this.#latches.get(token);
    if (latch === undefined || this.#tokenOf.get(ws) === token) {
      return true;
    }
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, this.#detachTimeoutS * 1000, false);
      void latch.gone.then(() => {
        clearTimeout(timer);
        resolve(true);
      });
    });
  }

  #unlatch(token: string | undefined): void {
    if (token !== undefined) {
      this.#latches.get(token)?.release();
      this.#latches.delete(token);
    }
  }
}
