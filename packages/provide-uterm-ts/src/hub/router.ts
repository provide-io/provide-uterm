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

import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import { MSG_CONTROL_TRANSFER, MSG_PRESENCE_LEAVE, MSG_PRESENCE_SYNC } from "../deckmux/protocol.ts";
import { makeHijackStateFrame } from "../frames/index.ts";
import { monoToWall } from "./frames.ts";
import type { BrowserRole, Connection, WorkerSocket, WorkerTermState } from "./models.ts";
import { carriesOutput, type OutputRules, redactForRecipient } from "./output-redaction.ts";
import type { WorkerRegistry } from "./registry.ts";

/**
 * How long one browser send may take before it counts as dead.
 *
 * A browser that cannot accept a frame within this is not slow, it is gone —
 * and holding the session open for it would keep its lease alive.
 */
export const BROADCAST_SEND_TIMEOUT_S = 5;

/**
 * How much one browser that never finishes its startup sequence may accumulate.
 *
 * At the cap the queue refuses rather than evicting its oldest: dropping the
 * newest loses the tail of a session, dropping the oldest loses its beginning
 * *and* renumbers everything the user already saw.
 */
export const STARTUP_BUFFER_MAX_FRAMES = 256;

/** The screen frame: held and coalesced rather than dropped. */
export const SNAPSHOT_FRAME_TYPE = "snapshot";

/** Held as the fact that there is one: it says something else to its owner than to the rest. */
export const HIJACK_STATE_FRAME_TYPE = "hijack_state";

/** Each says all there is to say, so only the newest is worth keeping. */
const WHOLE_STATE_FRAME_TYPES: ReadonlySet<unknown> = new Set([SNAPSHOT_FRAME_TYPE, HIJACK_STATE_FRAME_TYPE]);

/** What outlives the startup window besides the inspect channel. */
const HELD_FRAME_TYPES: ReadonlySet<unknown> = new Set([
  MSG_PRESENCE_SYNC,
  MSG_PRESENCE_LEAVE,
  MSG_CONTROL_TRANSFER,
  SNAPSHOT_FRAME_TYPE,
  "worker_connected",
  "worker_disconnected",
  "input_mode_changed",
]);

/**
 * Whether `message` must be held for browsers still inside their startup window.
 *
 * A browser mid-handshake is not in the broadcast set, so whatever is broadcast
 * meanwhile is lost. That is right for most frames and wrong for some, and the
 * difference is whether the startup sequence already carries the same thing.
 *
 * A `term` chunk is covered by the `initial_snapshot` the hello hands over, so
 * replaying it would print the screen twice. It is correctly dropped.
 *
 * `hijack_state` is sent directly during startup too, and so are the worker's
 * presence and the input mode, in the hello. But each says how things were when
 * it was sent: a hijack that begins between that and the activation was unknown
 * to the browser until the next change.
 *
 * `snapshot` was dropped on the reasoning that "a newer one supersedes it" —
 * which assumes there IS a newer one. A terminal that emits one burst and then
 * goes idle produces exactly one, and losing it leaves the browser on the
 * pre-burst screen forever. Snapshots are held but COALESCED: absolute screen
 * state, so only the newest is worth keeping.
 *
 * The inspect channel has no such replay — its rows are appended without
 * dedupe, so a dropped `http_req` is missing for the life of the session. The
 * DeckMux roster and control frames are the same: the startup `presence_sync`
 * is computed at THIS browser's join, so it cannot carry a user who arrives, a
 * user who leaves, or a handover that happens while it is still starting up.
 *
 * `presence_update` is deliberately excluded: transient per-user state the next
 * one supersedes, frequent enough to crowd out the cap above.
 */
export function survivesStartupWindow(message: Record<string, unknown>): boolean {
  return message._channel === "http" || HELD_FRAME_TYPES.has(message.type);
}

/** A browser connection the router can write to. */
interface BrowserSocket extends Connection {
  sendText(payload: string): Promise<void>;
}

/** The hub surface the router reaches back through. */
export interface RouterHubCallbacks {
  /** The worker table broadcasts read. */
  registry: WorkerRegistry<WorkerTermState>;
  /** Browsers that have connected but not finished their handshake. */
  startupPendingBrowsers: Set<Connection>;
  /** What each of those browsers has missed, in arrival order. */
  startupPendingFrames: Map<Connection, Record<string, unknown>[]>;
  /** The output policy, where one is configured. */
  readonly outputRules?: OutputRules;
  /** Whether any hijack is active on `state`. */
  isHijacked(state: WorkerTermState): boolean;
  /** Whether a dashboard hijack is active on `state`. */
  isDashboardHijackActive(state: WorkerTermState): boolean;
  /** Whether an unexpired REST lease is held on `state`. */
  hasValidRestLease(state: WorkerTermState): boolean;
  /** Drop dead sockets, reporting whether the hijack state changed. */
  removeDeadBrowsers(workerId: string, dead: Set<Connection>): Promise<boolean>;
}

/** Who holds a worker, as `ws`, which is one of its browsers, is told. */
export function hijackStateFrame(
  hub: Pick<RouterHubCallbacks, "isHijacked" | "isDashboardHijackActive" | "hasValidRestLease">,
  state: WorkerTermState,
  ws: Connection,
): Record<string, unknown> {
  const isRest = hub.hasValidRestLease(state);
  // A live REST lease is the one that governs the deadline shown; the
  // dashboard expiry only applies when no REST lease is held.
  const leaseExpiresAt =
    isRest && state.hijackSession !== undefined ? state.hijackSession.leaseExpiresAt : state.hijackOwnerExpiresAt;
  return makeHijackStateFrame({
    hijacked: hub.isHijacked(state),
    owner: hijackOwnerLabel(hub.isDashboardHijackActive(state), isRest, state.hijackOwner === ws) ?? null,
    leaseExpiresAt: monoToWall(leaseExpiresAt) ?? null,
    inputMode: state.inputMode,
  }) as unknown as Record<string, unknown>;
}

/** Construction options for {@link MessageRouter}. */
export interface MessageRouterOptions {
  /** Cross-cutting state and cleanup, injected to avoid importing the hub. */
  hub: RouterHubCallbacks;
  /** Per-send timeout; defaults to {@link BROADCAST_SEND_TIMEOUT_S}. */
  sendTimeoutS?: number;
}

/**
 * Encode a message for a browser socket.
 *
 * A `term` message is raw terminal data; everything else is a framed control
 * envelope. The mirror image of the worker-bound dispatch, with the same
 * consequence reversed — a control frame sent down the terminal path would
 * render its JSON onto the user's screen.
 */
export function encodeBrowserFrame(message: Record<string, unknown>): string {
  if (String(message.type ?? "") === "term") {
    return encodeTerminalData(String(message.data ?? ""));
  }
  return encodeControlFrame(message);
}

/**
 * The owner label for a hijack-state frame, from one browser's point of view.
 *
 * Three values: `me` for the holder, `other` for anyone else, nothing for
 * nobody. It is per-recipient, so a single broadcast produces different
 * frames for different browsers.
 *
 * A REST lease is always `other`: no browser holds it, and a stale socket
 * left in the owner slot must not make that browser's UI believe it is in
 * control.
 */
export function hijackOwnerLabel(isDashboard: boolean, isRest: boolean, holdsLease: boolean): string | undefined {
  if (isDashboard && holdsLease) {
    return "me";
  }
  if (isDashboard || isRest) {
    return "other";
  }
  return undefined;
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
  ): Promise<void> {
    const recipients = this.#recipients(state);
    if (survivesStartupWindow(message)) {
      this.#holdForStarting(state, message);
    }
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

  /** Hold a frame for the browsers of `state` still inside their startup window. */
  #holdForStarting(state: WorkerTermState, message: Record<string, unknown>): void {
    for (const ws of state.browsers.keys()) {
      if (this.#hub.startupPendingBrowsers.has(ws)) {
        this.#bufferStartupFrame(ws, message);
      }
    }
  }

  #bufferStartupFrame(ws: Connection, message: Record<string, unknown>): void {
    const queued = this.#hub.startupPendingFrames.get(ws) ?? [];
    if (WHOLE_STATE_FRAME_TYPES.has(message.type)) {
      // Absolute state: keep the newest and drop the one it replaces, so
      // a terminal busy through the whole window cannot spend the cap on
      // screens nobody will ever see.
      const others = queued.filter((frame) => frame.type !== message.type);
      this.#hub.startupPendingFrames.set(ws, [...others, message]);
      return;
    }
    if (queued.length >= STARTUP_BUFFER_MAX_FRAMES) {
      return;
    }
    queued.push(message);
    this.#hub.startupPendingFrames.set(ws, queued);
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
    this.#holdForStarting(state, { type: HIJACK_STATE_FRAME_TYPE });
    // Built for everybody before any of them is sent, so that one broadcast
    // tells one story.
    const payloads = new Map(
      this.#recipients(state).map((ws) => [ws, encodeBrowserFrame(hijackStateFrame(this.#hub, state, ws))]),
    );
    const dead = await this.#sendAll([...payloads.keys()], (ws) => payloads.get(ws) as string);
    return suppressErrors ? new Set<Connection>() : dead;
  }
}
