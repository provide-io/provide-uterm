//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Worker and browser connection lifecycle.
 *
 * Port of the Python module `provide.uterm.server.bridge.hub.connection` and
 * the Go package `hub` (`connection*.go`).
 *
 * Three of the decisions here carry a scar, and each is noted where it is
 * made: a worker reconnect must not invalidate a live lease, the worker cap
 * counts new ids only, and the per-principal browser quota has to balance
 * exactly even when registration fails halfway through.
 */

import { identityIn } from "../auth/tenancy.ts";
import { WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON } from "../bridge/contracts.ts";
import { heldBy, tellToPause } from "./lease.ts";
import { type BrowserRole, type Connection, type InputMode, type WorkerSocket, WorkerTermState } from "./models.ts";
import { redactForRecipient } from "./output-redaction.ts";
import { takeWhoWaits } from "./screen-for-one.ts";
import { type GreetedHub, tellBacklog } from "./startup-backlog.ts";

/** Raised when the hub is already holding as many workers as it will. */
export class WorkerCapacityError extends Error {
  constructor() {
    super("worker capacity exceeded");
    this.name = "WorkerCapacityError";
  }
}

/** Raised when a newer connection of the worker stands: the older one is not to displace it. */
export class WorkerReplacedError extends Error {
  constructor(workerId: string) {
    super(`a newer connection of ${workerId} stands`);
    this.name = "WorkerReplacedError";
  }
}

/** Tell a worker that a later connection of its id stands. It may be gone already. */
export function closeReplaced(ws: WorkerSocket): void {
  try {
    ws.close?.(WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON);
  } catch {
    // Nobody is left to be told.
  }
}

let arrivals = 0;

/**
 * The place of a worker's connection in the order in which they arrive.
 *
 * Taken before the upgrade is answered, for the answer may take longer than
 * the worker waits: it comes back, and its older connection is ready after the
 * newer.
 */
export function workerArrival(): number {
  arrivals += 1;
  return arrivals;
}

/** Raised when a principal already holds as many browsers as it may. */
export class ConnectionQuotaError extends Error {
  constructor() {
    super("too many connections");
    this.name = "ConnectionQuotaError";
  }
}

/** Event types that mean a resume frame has already gone out. */
const RESUME_ALREADY_SENT = new Set(["hijack_owner_expired", "hijack_lease_expired"]);

/** Event types that end the backwards scan without answering it. */
const RESUME_SCAN_STOPS = new Set(["hijack_acquired", "hijack_released"]);

/** The hub surface the connection manager reaches back through. */
export interface ConnectionHubCallbacks extends GreetedHub {
  /** How many distinct workers the hub will hold. */
  maxWorkers: number;
  /** How many browsers one authenticated principal may hold. */
  maxConnectionsPerPrincipal: number;
  /** A worker that has just connected could not be told of the lease. */
  pauseFailed?(workerId: string, error: unknown): void;
}

/** Construction options for {@link ConnectionManager}. */
export interface ConnectionManagerOptions {
  /** Cross-cutting state and predicates, injected to avoid importing the hub. */
  hub: ConnectionHubCallbacks;
  /** Monotonic clock in seconds. */
  now?: () => number;
  /** Wall clock in seconds, for what a worker is sent. */
  wallNow?: () => number;
  /** Makes the token `ws` may come back with, when there is anywhere to keep one. */
  createResumeToken?: ((workerId: string, role: BrowserRole, ws: Connection) => Promise<string>) | undefined;
}

/** What a browser is told about the session it has just joined. */
export interface BrowserRegistration {
  /** Whether anyone holds the worker. */
  isHijacked: boolean;
  /** Whether this browser is the one holding it. */
  hijackedByMe: boolean;
  /** Whether the worker itself is connected. */
  workerOnline: boolean;
  /** Whether input is gated behind the lease or open to operators. */
  inputMode: InputMode;
  /** The last screen the worker sent, so the page renders immediately. */
  initialSnapshot?: Record<string, unknown> | undefined;
  /** Token this browser can reconnect with, when resume is configured. */
  resumeToken?: string | undefined;
}

/** Options for {@link ConnectionManager.registerBrowser}. */
export interface RegisterBrowserOptions {
  /** Hold broadcasts back until the startup frames have been sent. */
  deferBroadcast?: boolean;
}

/** The outcome of a browser disconnect. */
export interface DisconnectOutcome {
  /** Whether the departing browser held the dashboard lease. */
  wasOwner: boolean;
  /** Whether a REST lease is still live. */
  restStillActive: boolean;
  /** Whether the worker still needs a resume frame. */
  resumeWithoutOwner: boolean;
}

/** Monotonic seconds, from a clock that cannot jump backwards. */
function monotonicNow(): number {
  return performance.now() / 1000;
}

/**
 * Whether a resume frame is still owed, from the worker's event history.
 *
 * Scans backwards and stops at the first hijack lifecycle event. Checking
 * only the newest event is fragile: a snapshot arriving after an expiry
 * would hide the marker and cause a second resume to be sent.
 *
 * An acquire or release ends the scan without answering — the session was
 * taken or given up since, so anything older says nothing about now.
 */
export function scanEventsForResume(state: WorkerTermState): boolean {
  const events = state.events.toArray();
  for (let index = events.length - 1; index >= 0; index -= 1) {
    const eventType = events[index]?.type;
    if (typeof eventType !== "string") {
      continue;
    }
    if (RESUME_ALREADY_SENT.has(eventType)) {
      return false;
    }
    if (RESUME_SCAN_STOPS.has(eventType)) {
      break;
    }
  }
  return true;
}

/** Whom a browser is counted against, among the people of every tenant, if anybody. */
function countedPerson(ws: Connection): string | undefined {
  const principal = (ws as { state?: { utermPrincipal?: { subjectId?: unknown; tenantId?: string | null } } }).state
    ?.utermPrincipal;
  const subjectId = principal?.subjectId;
  // Anonymous and unauthenticated connections are the auth layer's problem,
  // not the quota's.
  if (typeof subjectId !== "string" || subjectId === "" || subjectId === "anonymous") {
    return undefined;
  }
  return identityIn(principal?.tenantId, subjectId);
}

/** Worker and browser connection lifecycle. */
export class ConnectionManager {
  readonly #hub: ConnectionHubCallbacks;
  readonly #now: () => number;
  readonly #wallNow: () => number;
  readonly #createResumeToken: ConnectionManagerOptions["createResumeToken"];
  /**
   * Which browsers each authenticated principal currently holds.
   *
   * One structure rather than a counter plus a reverse map: the two can only
   * drift apart if they are maintained separately, and a drifted counter is
   * unrecoverable — nothing reaps it, so the principal stays locked out.
   */
  readonly #principalBrowsers = new Map<string, Set<Connection>>();
  /** Which principal each browser was counted against. */
  readonly #wsPrincipal = new Map<Connection, string>();

  constructor(options: ConnectionManagerOptions) {
    this.#hub = options.hub;
    this.#now = options.now ?? monotonicNow;
    this.#wallNow = options.wallNow ?? (() => Date.now() / 1000);
    this.#createResumeToken = options.createResumeToken;
  }

  /**
   * Register `ws` as the worker for `workerId`.
   *
   * Reports whether the worker had a lease that has expired and has none now,
   * so that the caller can tell the browsers. A connection that stood until now
   * is closed with a code that tells it not to come back.
   *
   * A lease is cleared **only when it has actually expired**, whoever has it.
   * Worker sockets drop routinely — a Durable Object rotating, a manager
   * restarting, a network blip — and clearing the hijack on every register
   * meant one blip silently invalidated the holder's hijack id, every later
   * send 404'd, and a long run cratered. Time-bounded expiry is the security
   * guarantee; a reconnect is not a security event.
   *
   * A worker that connects under a lease is told to pause before anything else
   * is sent to it. It is not waited for: what is sent later arrives later.
   *
   * @param arrival The connection's {@link workerArrival}; without one it
   *   arrives now.
   * @throws {WorkerReplacedError} When one that arrived later stands.
   * @throws {WorkerCapacityError} When a *new* worker id arrives at capacity.
   *   A known id is always readmitted, or the cap would leave a full hub
   *   unable to heal.
   */
  registerWorker(workerId: string, ws: WorkerSocket, arrival: number = workerArrival()): boolean {
    const known = this.#hub.registry.contains(workerId);
    if (!known && this.#hub.registry.size >= this.#hub.maxWorkers) {
      throw new WorkerCapacityError();
    }
    const state = this.#hub.registry.setDefault(workerId, new WorkerTermState({ now: this.#now }));
    if (state.workerWs !== undefined && arrival < state.workerArrival) {
      throw new WorkerReplacedError(workerId);
    }

    const lease = state.lease;
    const { restExpired, dashExpired } = lease.expire(this.#now());
    state.applyLease(lease);
    if (!lease.isIdle) {
      tellToPause(ws, heldBy(lease), this.#wallNow()).catch((error: unknown) => {
        // It is gone already, and will be taken off.
        this.#hub.pauseFailed?.(workerId, error);
      });
    }
    const replaced = state.workerWs === ws ? undefined : state.workerWs;
    state.workerWs = ws;
    state.workerArrival = arrival;
    // It is asked for a screen for everybody.
    takeWhoWaits(state);
    if (replaced !== undefined) {
      closeReplaced(replaced);
    }
    return (restExpired || dashExpired) && lease.isIdle;
  }

  /**
   * Clear `ws` as the worker for `workerId`, if it is still the current one.
   *
   * A socket a replacement has already taken over from is left alone: the
   * replacement is the live worker, and tearing its state down because the
   * old socket finally noticed it had closed would disconnect it.
   */
  deregisterWorker(workerId: string, ws: WorkerSocket): { shouldBroadcast: boolean; wasHijacked: boolean } {
    const state = this.#hub.registry.get(workerId);
    if (state === undefined || state.workerWs !== ws) {
      return { shouldBroadcast: false, wasHijacked: false };
    }
    const wasHijacked = state.hijackSession !== undefined || state.hijackOwner !== undefined;
    state.workerWs = undefined;
    state.hijackSession = undefined;
    state.hijackOwner = undefined;
    state.hijackOwnerExpiresAt = undefined;
    return { shouldBroadcast: true, wasHijacked };
  }

  /**
   * Apply a `worker_hello`: set the input mode and record the protocol version.
   *
   * Refuses to open input while a session is held — that would let every
   * operator type into a session someone else is driving.
   */
  setWorkerHello(workerId: string, mode: InputMode, protocolVersion?: number): boolean {
    const state = this.#hub.registry.get(workerId);
    if (state === undefined) {
      return false;
    }
    // A hello may raise the mode, never lower a decided one. Two reasons to
    // refuse and both are needed: a lease is actually held, or somebody decided
    // the mode through an authenticated route. The second is the window the
    // lease check alone left open — an operator sets `hijack` and then acquires,
    // and a hello landing between those steps reverted the mode, so the acquire
    // was refused for being in open mode and the operator's only clue was a
    // failure that looked like their own mistake.
    //
    // Keyed on whether the hello would actually lower the mode rather than on
    // its value, so a hello agreeing with a decided `open` is not a downgrade.
    const wouldLower = mode === "open" && state.inputMode === "hijack";
    if (wouldLower && (state.inputModeSetByOperator || this.#hub.isHijacked(state))) {
      return false;
    }
    // A hello that raised over a decided `open` has replaced what somebody
    // decided, so the decision no longer holds the worker to anything: kept, it
    // would refuse the worker its own way back to `open` for good.
    if (mode !== state.inputMode) {
      state.inputModeSetByOperator = false;
    }
    state.inputMode = mode;
    if (protocolVersion !== undefined) {
      state.protocolVersion = protocolVersion;
    }
    return true;
  }

  /**
   * Register `ws` as a browser and describe the session it has joined.
   *
   * The quota is taken *before* anything else, so a rejected connection never
   * mints a resume token it will not use. Everything after the increment is
   * rolled back on failure: a leaked slot is unrecoverable, because nothing
   * reaps the counter and the principal stays locked out at their limit.
   *
   * @throws {ConnectionQuotaError} When the principal is at their limit.
   */
  async registerBrowser(
    workerId: string,
    ws: Connection,
    role: BrowserRole,
    options: RegisterBrowserOptions = {},
  ): Promise<BrowserRegistration> {
    const person = countedPerson(ws);
    if (person !== undefined) {
      const held = this.#principalBrowsers.get(person) ?? new Set<Connection>();
      if (held.size >= this.#hub.maxConnectionsPerPrincipal) {
        throw new ConnectionQuotaError();
      }
      held.add(ws);
      this.#principalBrowsers.set(person, held);
      this.#wsPrincipal.set(ws, person);
    }

    try {
      let resumeToken: string | undefined;
      if (this.#createResumeToken !== undefined) {
        resumeToken = await this.#createResumeToken(workerId, role, ws);
      }
      const state = this.#hub.registry.setDefault(workerId, new WorkerTermState({ now: this.#now }));
      state.browsers.set(ws, role);
      if (options.deferBroadcast === true) {
        this.#hub.startupPendingBrowsers.add(ws);
      }
      const registration: BrowserRegistration = {
        isHijacked: this.#hub.isHijacked(state),
        hijackedByMe: this.#hub.isDashboardHijackActive(state) && state.hijackOwner === ws,
        workerOnline: state.workerWs !== undefined,
        inputMode: state.inputMode,
        initialSnapshot: state.lastSnapshot,
        ...(resumeToken === undefined ? {} : { resumeToken }),
      };
      if (state.lastSnapshot !== undefined) {
        // The same policy the live screen goes through, or joining would be
        // the way to read what watching does not show.
        registration.initialSnapshot = await redactForRecipient(
          this.#hub.outputRules,
          state.lastSnapshot,
          { workerId, ws, role },
          "snapshot",
        );
      }
      return registration;
    } catch (error) {
      // Nobody else will: the caller has no registration to disconnect.
      this.#hub.registry.get(workerId)?.browsers.delete(ws);
      this.#hub.startupPendingBrowsers.delete(ws);
      this.#hub.startupPendingFrames.delete(ws);
      this.#releaseQuota(ws);
      throw error;
    }
  }

  /**
   * Let broadcasts reach `ws` now that it was greeted, and tell it first what was broadcast meanwhile.
   *
   * @throws What {@link tellBacklog} does: the connection is then to end.
   */
  activateBrowserBroadcasts(workerId: string, ws: Connection): Promise<void> {
    return tellBacklog(this.#hub, workerId, ws);
  }

  /**
   * Handle a browser disconnecting.
   *
   * Reports what the caller has to do about it: whether the departing browser
   * held the lease, whether a REST lease survives it, and whether the worker
   * is still owed a resume frame.
   */
  cleanupBrowserDisconnect(workerId: string, ws: Connection, ownedHijack: boolean): DisconnectOutcome {
    const state = this.#hub.registry.get(workerId);
    let wasOwner = false;
    let restStillActive = false;
    let resumeWithoutOwner = false;

    if (state !== undefined) {
      wasOwner = this.#hub.isDashboardHijackActive(state) && state.hijackOwner === ws;
      state.browsers.delete(ws);
      if (wasOwner) {
        state.hijackOwner = undefined;
        state.hijackOwnerExpiresAt = undefined;
        restStillActive = this.#hub.hasValidRestLease(state);
      } else if (ownedHijack && state.workerWs !== undefined && !this.#hub.isHijacked(state)) {
        resumeWithoutOwner = scanEventsForResume(state);
      }
    }
    this.#releaseQuota(ws);
    this.#hub.startupPendingBrowsers.delete(ws);
    this.#hub.startupPendingFrames.delete(ws);
    return { wasOwner, restStillActive, resumeWithoutOwner };
  }

  /** How many browsers `person`, which is a name within a tenant, currently holds, for inspection. */
  principalConnectionCount(person: string): number {
    return this.#principalBrowsers.get(person)?.size ?? 0;
  }

  /**
   * Give back whatever `ws` was counted against.
   *
   * The exact inverse of the increment, used both by a failed registration
   * and by a clean disconnect, so the two can never drift apart.
   */
  #releaseQuota(ws: Connection): void {
    const person = this.#wsPrincipal.get(ws);
    if (person === undefined) {
      return;
    }
    this.#wsPrincipal.delete(ws);
    const held = this.#principalBrowsers.get(person);
    held?.delete(ws);
    if (held?.size === 0) {
      // Drop the empty set rather than leaving it: a hub that has seen many
      // principals would otherwise keep one entry each, forever.
      this.#principalBrowsers.delete(person);
    }
  }
}
