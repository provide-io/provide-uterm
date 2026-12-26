//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Outbound frame plumbing: the hub's busiest path.
 *
 * Port of the Python modules
 * `provide.uterm.server.bridge.hub.router_impl` and `...router_broadcast`,
 * and the Go package `hub` (`router*.go`).
 *
 * Broadcast runs once per outbound terminal frame, so the shape here is
 * about not letting one bad browser cost the others: sends fan out
 * concurrently, each with its own timeout, and whatever fails is collected
 * and cleaned up in one pass afterwards.
 */

import {
  encodeBrowserFrame,
  HIJACK_STATE_FRAME_TYPE,
  type HijackStanding,
  hijackStateFrame,
  isFor,
} from "./browser-frames.ts";
import type { BrowserRole, Connection, WorkerSocket, WorkerTermState } from "./models.ts";
import { carriesOutput, type OutputRules, redactForRecipient } from "./output-redaction.ts";
import type { WorkerRegistry } from "./registry.ts";
import { holdForStarting, type StartingBrowsers } from "./startup-backlog.ts";

/**
 * How long one browser send may take before it counts as dead.
 *
 * A browser that cannot accept a frame within this is not slow, it is gone —
 * and holding the session open for it would keep its lease alive.
 */
export const BROADCAST_SEND_TIMEOUT_S = 5;

/** A browser connection the router can write to. */
interface BrowserSocket extends Connection {
  sendText(payload: string): Promise<void>;
}

/** The hub surface the router reaches back through. */
export interface RouterHubCallbacks extends StartingBrowsers, HijackStanding {
  /** The worker table broadcasts read. */
  registry: WorkerRegistry<WorkerTermState>;
  /** The output policy, where one is configured. */
  readonly outputRules?: OutputRules;
  /** Drop dead sockets, reporting whether the hijack state changed. */
  removeDeadBrowsers(workerId: string, dead: Set<Connection>): Promise<boolean>;
}

/** Construction options for {@link MessageRouter}. */
export interface MessageRouterOptions {
  /** Cross-cutting state and cleanup, injected to avoid importing the hub. */
  hub: RouterHubCallbacks;
  /** Per-send timeout; defaults to {@link BROADCAST_SEND_TIMEOUT_S}. */
  sendTimeoutS?: number;
}

/** How long a worker may take to take in what it is sent. */
export const WORKER_SEND_TIMEOUT_S = 5;

/** Settle as `work` does, or reject once `seconds` have gone by. */
export async function withTimeout<T>(work: Promise<T>, seconds: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const expiry = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error("timed out")), seconds * 1000);
  });
  try {
    return await Promise.race([work, expiry]);
  } finally {
    clearTimeout(timer);
  }
}

/** Outbound frame plumbing for the hub. */
export class MessageRouter {
  readonly #hub: RouterHubCallbacks;
  readonly #sendTimeoutS: number;

  constructor(options: MessageRouterOptions) {
    this.#hub = options.hub;
    this.#sendTimeoutS = options.sendTimeoutS ?? BROADCAST_SEND_TIMEOUT_S;
  }

  /**
   * Send `message` to every browser attached to `workerId`.
   *
   * Sends fan out concurrently: sequentially, one stalled browser would make
   * every browser behind it wait out the whole timeout before seeing a
   * frame. Failures are collected rather than raised, then cleaned up in one
   * pass — and if losing them changed who holds the session, the survivors
   * are told.
   */
  async broadcast(
    workerId: string,
    message: Record<string, unknown>,
    expectedWorker?: WorkerSocket,
    expectedEventSeq?: number,
  ): Promise<void> {
    const state = this.#hub.registry.get(workerId);
    if (state === undefined) {
      return;
    }

    if (expectedWorker !== undefined || expectedEventSeq !== undefined) {
      if (
        expectedWorker === undefined ||
        expectedEventSeq === undefined ||
        !this.#isCurrentSnapshot(state, expectedWorker, expectedEventSeq)
      ) {
        return;
      }
      const predecessor = state.snapshotEgressTail;
      // Declared, not initialised: the Promise executor runs synchronously, so
      // `release` is always assigned before the next line. A `() => {}`
      // placeholder here would be unreachable by construction and show up as a
      // permanently uncovered function.
      let release!: () => void;
      const current = new Promise<void>((resolve) => {
        release = resolve;
      });
      state.snapshotEgressTail = predecessor.then(() => current);
      await predecessor;
      try {
        const currentState = this.#hub.registry.get(workerId);
        if (currentState !== state || !this.#isCurrentSnapshot(currentState, expectedWorker, expectedEventSeq)) {
          return;
        }
        await this.#broadcastToState(workerId, message, state, () =>
          this.#isCurrentSnapshot(state, expectedWorker, expectedEventSeq),
        );
      } finally {
        release();
      }
      return;
    }

    await this.#broadcastToState(workerId, message, state);
  }

  /** Send `message` to those browsers of `workerId` that are in `only`. */
  async tellOnly(workerId: string, message: Record<string, unknown>, only: ReadonlySet<Connection>): Promise<void> {
    const state = this.#hub.registry.get(workerId);
    if (state !== undefined) {
      await this.#broadcastToState(workerId, message, state, undefined, only);
    }
  }

  /** Whether a snapshot still belongs to the current worker generation and sequence. */
  #isCurrentSnapshot(state: WorkerTermState, worker: WorkerSocket, eventSeq: number): boolean {
    return state.workerWs === worker && state.lastSnapshot?.event_seq === eventSeq;
  }

  /**
   * Send to one already-resolved worker state.
   *
   * `isCurrent` is asked again once the output policy has answered: the screen
   * may have been superseded while it was being read.
   */
  async #broadcastToState(
    workerId: string,
    message: Record<string, unknown>,
    state: WorkerTermState,
    isCurrent?: () => boolean,
    only?: ReadonlySet<Connection>,
  ): Promise<void> {
    const recipients = this.#recipients(state).filter((ws) => isFor(ws, message) && only?.has(ws) !== false);
    holdForStarting(this.#hub, state, message, only);
    const payload = encodeBrowserFrame(message);
    let payloadFor = (_ws: BrowserSocket): string => payload;
    if (this.#hub.outputRules !== undefined && carriesOutput(message)) {
      const roles = new Map(recipients.map((ws) => [ws, state.browsers.get(ws)]));
      const byRole = await this.#payloadsByRole(workerId, message, roles);
      if (isCurrent?.() === false) {
        return;
      }
      payloadFor = (ws) => byRole.get(roles.get(ws)) as string;
    }

    const dead = await this.#sendAll(recipients, payloadFor);
    if (dead.size === 0) {
      return;
    }
    const changed = await this.#hub.removeDeadBrowsers(workerId, dead);
    if (changed) {
      await this.broadcastHijackState(workerId);
    }
  }

  /**
   * What each role is sent of `message`, resolved before anything goes out.
   *
   * Once per role rather than once per browser: the rules are the role's, and
   * asking per viewer would multiply the policy calls by the audience.
   */
  async #payloadsByRole(
    workerId: string,
    message: Record<string, unknown>,
    roles: ReadonlyMap<BrowserSocket, BrowserRole | undefined>,
  ): Promise<Map<BrowserRole | undefined, string>> {
    const byRole = new Map<BrowserRole | undefined, string>();
    for (const [ws, role] of roles) {
      if (!byRole.has(role)) {
        const frame = await redactForRecipient(this.#hub.outputRules, message, { workerId, ws, role });
        byRole.set(role, encodeBrowserFrame(frame));
      }
    }
    return byRole;
  }

  /**
   * Tell every browser attached to `workerId` who holds the session.
   *
   * Each browser gets its own frame, because the answer to "is it mine?"
   * differs per recipient. Dead sockets are dropped and the survivors are
   * told again, since losing a browser can itself change the answer.
   */
  async broadcastHijackState(workerId: string): Promise<void> {
    const dead = await this.#sendHijackState(workerId);
    if (dead === undefined || dead.size === 0) {
      return;
    }
    await this.#hub.removeDeadBrowsers(workerId, dead);
    // A second pass for whoever is left: the browser that went away may have
    // been the one holding the session.
    await this.#sendHijackState(workerId, true);
  }

  /**
   * Send each browser of a worker its own frame, or none.
   *
   * For what depends on who is reading. Browsers inside their startup window
   * are left out: they are told what they need at its end.
   */
  async sendEach(
    workerId: string,
    payloadFor: (ws: Connection, role: BrowserRole) => string | undefined | Promise<string | undefined>,
  ): Promise<void> {
    const state = this.#hub.registry.get(workerId);
    if (state === undefined) {
      return;
    }
    const payloads = new Map<BrowserSocket, string>();
    for (const ws of this.#recipients(state)) {
      const payload = await payloadFor(ws, state.browsers.get(ws) as BrowserRole);
      if (payload !== undefined) {
        payloads.set(ws, payload);
      }
    }
    const dead = await this.#sendAll([...payloads.keys()], (ws) => payloads.get(ws) as string);
    if (dead.size > 0 && (await this.#hub.removeDeadBrowsers(workerId, dead))) {
      await this.broadcastHijackState(workerId);
    }
  }

  /** Who holds a worker, as `ws`, which is one of its browsers, is told. */
  hijackStateFor(workerId: string, ws: Connection): Record<string, unknown> {
    return hijackStateFrame(this.#hub, this.#hub.registry.get(workerId) as WorkerTermState, ws);
  }

  /** Browsers eligible to receive a frame right now. */
  #recipients(state: WorkerTermState): BrowserSocket[] {
    // A browser mid-handshake has not been told what session it is joining;
    // terminal output arriving first would render before the screen state.
    return [...state.browsers.keys()].filter((ws) => !this.#hub.startupPendingBrowsers.has(ws)) as BrowserSocket[];
  }

  /** Send to everyone concurrently, returning whoever failed. */
  async #sendAll(recipients: BrowserSocket[], payloadFor: (ws: BrowserSocket) => string): Promise<Set<Connection>> {
    const dead = new Set<Connection>();
    await Promise.all(
      recipients.map(async (ws) => {
        try {
          await withTimeout(ws.sendText(payloadFor(ws)), this.#sendTimeoutS);
        } catch {
          dead.add(ws);
        }
      }),
    );
    return dead;
  }

  /**
   * Send one pass of hijack-state frames.
   *
   * Returns the sockets that failed, or nothing when the worker has gone —
   * which can happen between the two passes, since the first one awaits.
   */
  async #sendHijackState(workerId: string, suppressErrors = false): Promise<Set<Connection> | undefined> {
    const state = this.#hub.registry.get(workerId);
    if (state === undefined) {
      return undefined;
    }
    holdForStarting(this.#hub, state, { type: HIJACK_STATE_FRAME_TYPE });
    // Built for everybody before any of them is sent, so that one broadcast
    // tells one story.
    const payloads = new Map(
      this.#recipients(state).map((ws) => [ws, encodeBrowserFrame(hijackStateFrame(this.#hub, state, ws))]),
    );
    const dead = await this.#sendAll([...payloads.keys()], (ws) => payloads.get(ws) as string);
    return suppressErrors ? new Set<Connection>() : dead;
  }
}
