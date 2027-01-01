//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The hub this server runs: the nine services, composed and wired to each
 * other.
 *
 * Port of `provide.uterm.server.bridge.hub.TermHub` — the composition rather
 * than the services. Every service was already ported and tested on its own in
 * `../hub/`; each one takes the surface it needs back from the hub as injected
 * callbacks, and until something supplied those callbacks there was no hub,
 * only nine pieces of one. This is what supplies them.
 *
 * The reference's remaining composition methods have no service of their own and are
 * written out here, exactly as the reference keeps them on the composed hub
 * (`router_impl`/`connection`): {@link SessionHub.appendEvent},
 * {@link SessionHub.commitSnapshotEvent},
 * {@link SessionHub.sendWorker}, {@link SessionHub.setInputMode},
 * {@link SessionHub.updateLastSnapshot} and {@link SessionHub.pruneIfIdle}.
 *
 * A command the input policy holds waits in {@link SessionHub.approvals}; what
 * is done with it is {@link ApprovalFlow}'s. The conversations with workers and
 * browsers are in `ws/`, and reach the terminals only through here.
 */

import {
  type BrowserRole,
  ConnectionManager,
  clampLease,
  encodeWorkerFrame,
  HijackLeaseManager,
  type HijackSession,
  InMemoryApprovalStore,
  InMemoryResumeStore,
  type InputMode,
  KeystrokeTracker,
  MessageRouter,
  type OutputRules,
  type OwnedSendFailure,
  PollingCoordinator,
  PresenceManager,
  type ResumeSession,
  type ResumeTokenStore,
  ResumeTokens,
  redactEventsForRecipient,
  redactForRecipient,
  redactTextsForRecipient,
  type StartupBacklog,
  StateStore,
  takeWhoWaits,
  WORKER_SEND_TIMEOUT_S,
  WorkerRegistry,
  type WorkerSocket,
  type WorkerTermState,
  withTimeout,
} from "../hub/index.ts";
import { RateLimiter } from "../ratelimit/index.ts";
import { digestsMatch } from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { ApprovalFlow } from "./approval-flow.ts";
import type { AuthorizableSession } from "./authorization.ts";
import type { AuthorizationProvider } from "./authorization-provider.ts";
import { Authorization } from "./authorization-service.ts";
import { EventLog, type StoredEvent } from "./event-log.ts";
import { HeldInput } from "./held-input.ts";
import type { InputPolicyGate } from "./input-policy.ts";
import { type OutputPolicy, type Reader, rulesOf } from "./output-policy.ts";
import { policyRole, type RoleHolder } from "./policy-role.ts";
import type { TelemetryEvent, TelemetrySink } from "./telemetry-webhook.ts";
import type { SessionPace } from "./ws/browser-outbox.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";
import type { BrowserJoinHook, BrowserLeaveHook, BrowserMessageHook } from "./ws/browser-socket.ts";

/** How long a dashboard holds a worker without a sign of life, in seconds — the reference's bound. */
export const SESSION_HUB_DASHBOARD_LEASE_S = 45;

/** How many distinct workers this hub will hold — the reference's bound. */
export const SESSION_HUB_MAX_WORKERS = 10000;

/** Cap on one browser's un-terminated input buffer — the reference's bound. */
export const SESSION_HUB_MAX_BUFFER_CHARS = 40000;

/** Cap on one REST send's keystrokes — the reference's bound. */
export const SESSION_HUB_MAX_INPUT_CHARS = 10000;

/** How many browsers one authenticated principal may hold. */
export const SESSION_HUB_MAX_CONNECTIONS_PER_PRINCIPAL = 25;

/**
 * Acquires per second one address may make — the reference's own default.
 *
 * The configuration key `rest_acquire_rate_limit_per_sec` overrides it, as the
 * reference's does; this is what a deployment that has never heard of the key
 * gets, which is what it got before the key existed.
 */
export const SESSION_HUB_REST_ACQUIRE_RATE = 5;

/**
 * Sends per second one address may make. Steps are charged against it too.
 *
 * Overridden by `rest_send_rate_limit_per_sec`.
 */
export const SESSION_HUB_REST_SEND_RATE = 20;

/** Messages per second one browser may type. Overridden by `browser_rate_limit_per_sec`. */
export const SESSION_HUB_BROWSER_RATE = 30;

/** Options for {@link SessionHub}. Defaults are the real clocks. */
export interface SessionHubOptions {
  /**
   * What a worker has to present to be let in.
   *
   * Without one no worker is, unless {@link allowWorkersWithoutToken} says so.
   */
  workerToken?: string | null | undefined;
  /** Let any worker in when there is no token to ask for. */
  allowWorkersWithoutToken?: boolean | undefined;
  /** End the connection of a worker that sends a frame which is not what it says, rather than drop the frame. */
  joinScreenTimeout?: "keep" | "retry" | "warn" | undefined;
  rejectInvalidWorkerFrames?: boolean | undefined;
  /** How much of one piece of output an event keeps, in characters. */
  maxEventDataChars?: number | undefined;
  /** Messages per second one browser may type. */
  browserRate?: number | undefined;
  /** Who decides what callers may do. The server's own rules unless something else is given. */
  authorization?: AuthorizationProvider | undefined;
  /** Who is told what happens to sessions. Nobody unless somebody is named. */
  telemetry?: TelemetrySink | undefined;
  /** Tell the policies a caller's own role, and not one its token's claims assert: `auth.delegate_roles`. */
  delegateRoles?: boolean | undefined;
  /** Where resume tokens are kept. In this process unless a store is given. */
  resumeStore?: ResumeTokenStore | undefined;
  /** The session that a worker is of. One that no session describes is of no tenant. */
  sessionOf?: ((workerId: string) => AuthorizableSession | undefined) | undefined;
  /** Whether a browser may come back to the session its token was made for. */
  mayResume?: ((kept: ResumeSession) => boolean) | undefined;
  /** Give a browser its role back although somebody else holds the hijack it had. */
  allowStaleOwnerRoleResume?: boolean | undefined;
  /** The last browser of a worker has gone. */
  onBrowsersGone?: ((workerId: string) => void) | undefined;
  /** Monotonic seconds, for lease arithmetic. */
  now?: (() => number) | undefined;
  /** Wall seconds, for the timestamps that leave the process. */
  wallNow?: (() => number) | undefined;
  /** How a poll waits. Injected so a test need not spend the time. */
  sleep?: ((seconds: number) => Promise<void>) | undefined;
  /** Asked before the holder of a lease types anything. Unset asks nobody. */
  inputPolicy?: InputPolicyGate | undefined;
  /**
   * What is hidden from whom in what a terminal shows, by the role somebody has
   * on this server. Unset hides nothing. The rules that keep credentials out of
   * stored events apply all the same.
   */
  outputPolicy?: OutputPolicy | undefined;
  /** Acquires per second one address may make. The reference's default if unset. */
  restAcquireRate?: number | undefined;
  /** Sends — and steps — per second one address may make. */
  restSendRate?: number | undefined;
  /** How many workers it holds. The reference's default if unset. */
  maxWorkers?: number | undefined;
  /** How many browsers one principal may hold. The reference's default if unset. */
  maxConnectionsPerPrincipal?: number | undefined;
  /**
   * Where a callback this hub invoked reports having failed.
   *
   * Defaults to a *real* logger, unlike the services in `../hub/`, which are
   * library modules and are right to default to silence. This is the composed
   * hub a server runs: the only two things written through it are a metrics
   * sink that threw and a hijack subscriber that rejected, both of which are
   * swallowed deliberately so observability cannot tear a session down — and
   * swallowing them into a noop logger is how a sink that fails on every call
   * fails forever with nothing written anywhere.
   */
  logger?: Logger | undefined;
  /**
   * Where this hub's counters go.
   *
   * Unset discards every one of them, which is what the store does with no
   * sink. That is the right default for a hub somebody embedded — they have
   * not asked for counters and must not be made to pay for them — but a
   * *hosted* server has to supply one, and `bootstrapServer` does.
   */
  onMetric?: ((name: string, value: number) => void) | undefined;
  /**
   * Notified when a worker's hijack state changes.
   *
   * Deliberately unset by default, matching the reference: this is an
   * embedder's extension point with no shipped consumer, and the transitions it
   * reports are already observable through the events log and the hijack-state
   * broadcast. What matters is that it is *reachable* from here — the reason
   * this option exists is that a hook nothing can reach is not a hook.
   */
  onHijackChanged?: ((workerId: string, enabled: boolean, owner?: string) => void | Promise<void>) | undefined;
}

/** Monotonic seconds, from a clock that cannot jump backwards. */
function monotonicNow(): number {
  return performance.now() / 1000;
}

/** Sleep for `seconds`, the only way this hub spends time. */
function realSleep(seconds: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, seconds * 1000);
  });
}

/** The hub: workers, leases, snapshots and the events log. */
export class SessionHub {
  /** The worker table every service reads. */
  readonly registry = new WorkerRegistry<WorkerTermState>();
  // Browsers still inside their startup window, and what each has missed
  // meanwhile: shared by the router, which fills them, and the connection
  // manager, which empties them.
  readonly #startupPendingBrowsers = new Set<object>();
  readonly #startupPendingFrames = new Map<object, StartupBacklog>();
  readonly store: StateStore;
  readonly lease: HijackLeaseManager;
  readonly router: MessageRouter;
  readonly presence: PresenceManager;
  readonly polling: PollingCoordinator;
  readonly connections: ConnectionManager;
  /**
   * What the lease routes charge a caller's address against.
   *
   * Composed here rather than per route so that a client's budget follows the
   * client and not the endpoint: one address hammering `acquire` on one worker
   * is refused on every other worker too, which is the point of a limit keyed
   * on where the traffic comes from.
   */
  readonly limiter: RateLimiter;
  /** Cap on one REST send's keystrokes. */
  readonly maxInputChars = SESSION_HUB_MAX_INPUT_CHARS;
  /** Cap on a line that is not complete yet. */
  readonly maxBufferChars = SESSION_HUB_MAX_BUFFER_CHARS;
  /** Who decides whether what is typed through a lease reaches the worker. */
  readonly inputPolicy: InputPolicyGate | undefined;
  /** The events kept per worker, and whoever watches them. */
  readonly events: EventLog;
  /** The commands that wait for somebody to approve them. */
  readonly approvals: InMemoryApprovalStore;
  /** What is done with them. */
  readonly approvalFlow: ApprovalFlow;
  /** What browsers type while a command of theirs waits. */
  readonly heldInput = new HeldInput(SESSION_HUB_MAX_BUFFER_CHARS);
  /** When each browser typed. */
  readonly keystrokes: KeystrokeTracker;
  /** The tokens browsers come back with. */
  readonly resume: ResumeTokens;
  /** Asked, in order, before a browser's message is handled here. */
  readonly browserMessageHooks: BrowserMessageHook[] = [];
  /** How fast each session may print for the browsers it has. */
  readonly browserPaces = new Map<string, SessionPace>();
  /** What the first hello says besides to the people of a session: what the parts of the server have to offer them. */
  presenceEnabled?: (workerId: string) => boolean;
  resetTurn?: (workerId: string) => void;
  externalRecording?: import("./external-recording.ts").ExternalRecording;
  readonly offers: Record<string, unknown> = {};
  /** Told of a browser once it was greeted and before it is shown the screen. */
  readonly browserJoinHooks: BrowserJoinHook[] = [];
  /** Told of a browser as it goes. It is no longer among those of its session. */
  readonly browserLeaveHooks: BrowserLeaveHook[] = [];
  /** Messages per second one browser may type. */
  readonly browserRate: number;
  /** Who decides what callers may do. */
  readonly authorization: Authorization;
  /** Who is told what happens to sessions, if anybody is. */
  readonly telemetry: TelemetrySink | undefined;
  /** How many browsers, and how many event streams, one principal may hold. */
  readonly maxConnectionsPerPrincipal: number;
  /** What the output policy hides from a reader. Unset when there is none. */
  readonly outputRules: OutputRules | undefined;
  readonly rejectsInvalidWorkerFrames: boolean;
  readonly allowStaleOwnerRoleResume: boolean;
  /** Where the conversations with workers and browsers say what went wrong. */
  readonly logger: Logger;
  readonly #options: SessionHubOptions;
  readonly #now: () => number;
  readonly #wallNow: () => number;
  readonly #sleep: (seconds: number) => Promise<void>;

  constructor(options: SessionHubOptions = {}) {
    const now = options.now ?? monotonicNow;
    const wallNow = options.wallNow ?? (() => Date.now() / 1000);
    this.#now = now;
    this.#wallNow = wallNow;
    this.#sleep = options.sleep ?? realSleep;
    this.inputPolicy = options.inputPolicy;
    this.keystrokes = new KeystrokeTracker({ now });
    this.events = new EventLog(this.registry, wallNow, options.maxEventDataChars);
    this.approvals = new InMemoryApprovalStore({ now: wallNow });
    this.approvalFlow = new ApprovalFlow(this);
    this.approvals.onExpired = (request) => this.approvalFlow.expire(request);
    this.#options = options;
    this.logger = options.logger ?? getLogger("provide.uterm.server.session_hub");
    this.telemetry = options.telemetry;
    this.authorization = new Authorization(options.authorization);
    this.browserRate = options.browserRate ?? SESSION_HUB_BROWSER_RATE;
    this.maxConnectionsPerPrincipal = options.maxConnectionsPerPrincipal ?? SESSION_HUB_MAX_CONNECTIONS_PER_PRINCIPAL;
    this.outputRules = rulesOf(options.outputPolicy, (caller) => this.policyRole(caller));
    const outputRules = this.outputRules === undefined ? {} : { outputRules: this.outputRules };
    this.rejectsInvalidWorkerFrames = options.rejectInvalidWorkerFrames ?? false;
    this.allowStaleOwnerRoleResume = options.allowStaleOwnerRoleResume ?? false;
    this.resume = new ResumeTokens(options.resumeStore ?? new InMemoryResumeStore({ now, wallNow }));

    // The hub's own monotonic clock, not the wall one: a bucket that refilled
    // against wall time would hand a flooding client a full budget the moment
    // the system clock stepped forward.
    this.limiter = new RateLimiter({
      restAcquireRate: options.restAcquireRate ?? SESSION_HUB_REST_ACQUIRE_RATE,
      restSendRate: options.restSendRate ?? SESSION_HUB_REST_SEND_RATE,
      now,
    });
    // The sinks are threaded rather than left unset. Every counter this server
    // emits is emitted *through the store* — the lease routes and the lease
    // manager both go through `store.metric` — so a store built without
    // `onMetric` is a server whose whole metrics surface is discarded at the
    // last hop, by code that reads correctly at every call site. That is not a
    // hypothetical: it is exactly how the C# port lost every counter, where the
    // hosted factory never assigned `TermHubConfig.OnMetric`.
    this.store = new StateStore({
      registry: this.registry,
      maxBufferChars: SESSION_HUB_MAX_BUFFER_CHARS,
      now,
      logger: this.logger,
      onMetric: options.onMetric,
      onHijackChanged: options.onHijackChanged,
    });
    // Every service below reaches back through `this`, so each callback is a
    // method reference rather than a copy of the predicate — one answer to
    // "is this hijacked?", not five that can drift apart.
    this.router = new MessageRouter({
      hub: {
        ...outputRules,
        registry: this.registry,
        startupPendingBrowsers: this.#startupPendingBrowsers,
        startupPendingFrames: this.#startupPendingFrames,
        isHijacked: (state) => this.store.isHijacked(state),
        isDashboardHijackActive: (state) => this.store.isDashboardHijackActive(state),
        hasValidRestLease: (state) => this.store.hasValidRestLease(state),
        removeDeadBrowsers: (workerId, dead) => this.lease.removeDeadBrowsers(workerId, dead),
      },
    });
    this.presence = new PresenceManager({
      joinScreenTimeout: options.joinScreenTimeout,
      warn: (workerId, state) =>
        this.router.tellOnly(
          workerId,
          { type: "error", message: "The worker has not sent its current screen." },
          state,
          state.awaitingScreen,
        ),
      hub: {
        registry: this.registry,
        isHijacked: (state) => this.store.isHijacked(state),
        isDashboardHijackActive: (state) => this.store.isDashboardHijackActive(state),
        resolveRoleForBrowser: async (ws, workerId) => this.registry.get(workerId)?.browsers.get(ws) ?? "viewer",
        sendWorker: (workerId, message) => this.sendWorker(workerId, message),
      },
      now,
      wallNow,
    });
    this.lease = new HijackLeaseManager({
      registry: this.registry,
      hub: {
        ...outputRules,
        isHijacked: (state) => this.store.isHijacked(state),
        isDashboardHijackActive: (state) => this.store.isDashboardHijackActive(state),
        hasValidRestLease: (state) => this.store.hasValidRestLease(state),
        canSendInput: (state, ws) => this.presence.canSendInput(state, ws),
        metric: (name) => {
          this.store.metric(name);
        },
        notifyHijackChanged: (workerId, enabled, owner) => {
          this.store.notifyHijackChanged(workerId, { enabled, owner });
        },
        sendWorker: (workerId, message) => this.sendWorker(workerId, message),
        broadcastHijackState: (workerId) => this.router.broadcastHijackState(workerId),
        appendEvent: (workerId, eventType) => this.appendEvent(workerId, eventType),
        pruneIfIdle: (workerId) => this.pruneIfIdle(workerId),
        leaseExpired: (workerId, kind) => this.report("hijack.expired", workerId, { metadata: { hijack_type: kind } }),
        recheckAndResume: (workerId, at) => this.lease.recheckAndResume(workerId, at),
      },
      dashboardLeaseSeconds: SESSION_HUB_DASHBOARD_LEASE_S,
      now,
      wallNow,
    });
    this.polling = new PollingCoordinator({
      hub: {
        registry: this.registry,
        requestSnapshot: (workerId) => this.presence.requestSnapshot(workerId),
        monotonic: now,
        sleep: this.#sleep,
      },
      wallNow,
    });
    this.connections = new ConnectionManager({
      hub: {
        registry: this.registry,
        startupPendingBrowsers: this.#startupPendingBrowsers,
        startupPendingFrames: this.#startupPendingFrames,
        maxWorkers: options.maxWorkers ?? SESSION_HUB_MAX_WORKERS,
        maxConnectionsPerPrincipal: this.maxConnectionsPerPrincipal,
        ...outputRules,
        isHijacked: (state) => this.store.isHijacked(state),
        isDashboardHijackActive: (state) => this.store.isDashboardHijackActive(state),
        hasValidRestLease: (state) => this.store.hasValidRestLease(state),
        requestScreenFor: (workerId, ws) => this.presence.requestScreenFor(workerId, ws),
        pauseFailed: (workerId, error) =>
          this.logger.debug({ worker_id: workerId, error: diagnosticCode(error) }, "pause_worker_failed"),
      },
      now,
      wallNow,
      createResumeToken: (workerId, role, ws) => this.resume.issue(workerId, role, ws as BrowserPeer),
    });
  }

  /** Which role of a caller the policies are told. */
  policyRole(caller: RoleHolder): BrowserRole {
    return policyRole(caller, this.#options.delegateRoles ?? true);
  }

  /** Whether a worker that presents `token` is let in. A blank one is none. */
  admitsWorker(token: string): boolean {
    return this.#options.workerToken?.trim()
      ? this.isWorkerToken(token)
      : (this.#options.allowWorkersWithoutToken ?? false);
  }

  /** Whether `token` is the one all workers have. It is never when there is none. */
  isWorkerToken(token: string): boolean {
    const { workerToken } = this.#options;
    return Boolean(workerToken?.trim()) && digestsMatch(token, workerToken as string);
  }

  /** The tenant that a session is of, or null for none. */
  tenantOf(sessionId: string): string | null {
    return this.sessionOf(sessionId)?.tenant_id ?? null;
  }

  /** The session that a worker is of, if one describes it. */
  sessionOf(workerId: string): AuthorizableSession | undefined {
    return this.#options.sessionOf?.(workerId);
  }

  /** Whether a browser may come back to the session `kept` was made for. */
  mayResume(kept: ResumeSession): boolean {
    return this.#options.mayResume?.(kept) ?? true;
  }

  /** A browser of `workerId` has gone. Whoever has to know is told when it was the last. */
  browserLeft(workerId: string): void {
    if ((this.registry.get(workerId)?.browsers.size ?? 0) === 0) {
      this.#options.onBrowsersGone?.(workerId);
    }
  }

  /** Tell whoever is told what happens to sessions, if anybody is. */
  report(
    event: string,
    workerId: string,
    { principal = null, role = null, metadata = {} }: Partial<Pick<TelemetryEvent, "principal" | "role" | "metadata">>,
  ): void {
    this.telemetry?.emit({
      event_type: event,
      worker_id: workerId,
      principal,
      role,
      metadata,
      timestamp: this.wallNow(),
    });
  }

  /** Send what `peer` typed under `generation`, if that is still how things are. */
  async sendTyped(
    workerId: string,
    data: string,
    peer: BrowserPeer,
    generation: number,
  ): Promise<OwnedSendFailure | undefined> {
    const message = { type: "input", data, ts: this.wallNow() };
    const failure = await this.lease.sendOwned(workerId, message, peer, generation);
    if (failure === undefined) {
      this.keystrokes.record(peer);
    }
    return failure;
  }

  /** Send one frame to every browser of a worker. */
  tell(workerId: string, frame: object): Promise<void> {
    return this.router.broadcast(workerId, frame as Record<string, unknown>);
  }

  /** Clamp a requested lease into the range this hub grants. */
  clampLease(leaseSeconds: number): number {
    return clampLease(leaseSeconds);
  }

  /** Monotonic seconds, as every lease deadline is measured in. */
  monotonic(): number {
    return this.#now();
  }

  /** Wall seconds, as every timestamp that leaves the process is in. */
  wallNow(): number {
    return this.#wallNow();
  }

  /**
   * A lease deadline, converted for whoever is going to read it.
   *
   * Leases are held monotonically so a system clock adjustment cannot make one
   * look renewed or long dead; a client compares the number against its own
   * wall clock, so the offset between the two is applied here at the boundary.
   */
  monoToWall(monoTs: number): number {
    return this.#wallNow() + (monoTs - this.#now());
  }

  /**
   * Send one message to a worker.
   *
   * Reports whether there was anybody to send it to, which is what separates
   * "the worker refused" from "there is no worker" at every call site above.
   * A socket that throws is treated as gone: the reference's own reading, and
   * the alternative is a hub that keeps addressing a closed connection. So is
   * one that does not take the message in time, or whoever asked would wait on it.
   */
  async sendWorker(workerId: string, message: Record<string, unknown>): Promise<boolean> {
    const socket = this.registry.get(workerId)?.workerWs;
    if (socket === undefined) {
      return false;
    }
    try {
      await withTimeout(socket.sendText(encodeWorkerFrame(message)), WORKER_SEND_TIMEOUT_S);
    } catch {
      return false;
    }
    return true;
  }

  /** The lease `hijackId` on a worker, while it is the one that is held. */
  liveLease(workerId: string, hijackId: string): HijackSession | undefined {
    const lease = this.registry.get(workerId)?.hijackSession;
    return lease?.hijackId === hijackId && lease.leaseExpiresAt > this.#now() ? lease : undefined;
  }

  /**
   * Type through a lease, or say why nothing was typed.
   *
   * Nothing is awaited between looking at the lease and writing to the worker,
   * so what is typed can never land under somebody else's.
   */
  async typeThroughLease(
    workerId: string,
    hijackId: string,
    keys: string,
  ): Promise<"invalid_owner" | "no_worker" | undefined> {
    if (this.liveLease(workerId, hijackId) === undefined) {
      return "invalid_owner";
    }
    const sent = await this.sendWorker(workerId, { type: "input", data: keys, ts: this.#wallNow() });
    return sent ? undefined : "no_worker";
  }

  /** Append one event to a worker's log, redacted, and return it. */
  async appendEvent(workerId: string, eventType: string, data: Record<string, unknown> = {}): Promise<StoredEvent> {
    return this.events.append(workerId, eventType, data);
  }

  /** Store one snapshot and its event under one sequence. See {@link EventLog.commitSnapshot}. */
  commitSnapshotEvent(workerId: string, snapshot: Record<string, unknown>): Promise<Record<string, unknown>>;
  commitSnapshotEvent(
    workerId: string,
    snapshot: Record<string, unknown>,
    expectedWorker: WorkerSocket,
  ): Promise<Record<string, unknown> | undefined>;
  async commitSnapshotEvent(
    workerId: string,
    snapshot: Record<string, unknown>,
    expectedWorker?: WorkerSocket,
  ): Promise<Record<string, unknown> | undefined> {
    return this.events.commitSnapshot(workerId, snapshot, expectedWorker);
  }

  /** Take the screen `worker` sent, and show it to its browsers. Nothing when another has its place by then. */
  async showSnapshot(workerId: string, snapshot: Record<string, unknown>, worker: WorkerSocket): Promise<void> {
    // Stored before it is announced, so that nobody can see the event
    // without the screen.
    const committed = await this.commitSnapshotEvent(workerId, snapshot, worker);
    if (committed !== undefined) {
      const state = this.registry.require(workerId);
      if (state.screenTimer !== undefined && state.workerWs === worker) takeWhoWaits(state);
      await this.router.broadcast(workerId, committed, worker, Number(committed.event_seq));
    }
  }

  /** Show the screen that `worker` answered with to those who wait for one; see `hub/screen-for-one.ts`. */
  async showThoseWhoWait(workerId: string, screen: Record<string, unknown>, worker: WorkerSocket): Promise<void> {
    const state = this.registry.get(workerId);
    if (state?.workerWs !== worker) {
      return;
    }
    await this.router.tellOnly(workerId, screen, state, takeWhoWaits(state));
  }

  /** Store the most recent screen a worker sent. */
  async updateLastSnapshot(workerId: string, snapshot: Record<string, unknown>): Promise<void> {
    const state = this.registry.get(workerId);
    if (state !== undefined) {
      state.lastSnapshot = snapshot;
    }
  }

  /**
   * A copy of the most recent screen a worker sent, or nothing when it never sent one.
   *
   * @param reader Who it is for. It is what the output policy lets it read, and
   *   for nobody the screen as it stands.
   */
  async getLastSnapshot(workerId: string, reader?: Reader): Promise<Record<string, unknown> | undefined> {
    const screen = structuredClone(this.registry.get(workerId)?.lastSnapshot);
    return screen === undefined || reader === undefined ? screen : this.screenFor(workerId, screen, reader);
  }

  /** `screen` as `reader` may read it. */
  screenFor(workerId: string, screen: Record<string, unknown>, reader: Reader): Promise<Record<string, unknown>> {
    return redactForRecipient(this.outputRules, screen, { workerId, ws: reader, role: undefined }, "snapshot");
  }

  /** What a session showed, as `reader` may read it. The rules are asked for once for all of it. */
  textsFor(workerId: string, texts: readonly string[], reader: Reader): Promise<readonly string[]> {
    return redactTextsForRecipient(this.outputRules, texts, { workerId, ws: reader, role: undefined });
  }

  /** The newest events of a worker, oldest first, as `reader` may read them. */
  async recentEvents(workerId: string, limit: number, reader: Reader): Promise<Record<string, unknown>[]> {
    const events = this.registry.get(workerId)?.events.toArray().slice(-limit) ?? [];
    return redactEventsForRecipient(this.outputRules, events, { workerId, ws: reader, role: undefined });
  }

  /**
   * Move a worker between `open` and `hijack`.
   *
   * Refuses to open a session somebody is holding: in open mode the lease
   * stops gating input, so opening one mid-hijack would let every operator
   * type into a terminal one of them believes they alone are driving.
   *
   * @returns The reference's `(ok, reason)` pair — `not_found` for a worker
   *   this hub does not know, `active_hijack` for one that is held.
   */
  async setInputMode(
    workerId: string,
    requested: InputMode,
  ): Promise<{ ok: boolean; reason?: string; effective?: InputMode }> {
    const state = this.registry.get(workerId);
    if (state === undefined) {
      return { ok: false, reason: "not_found" };
    }
    const mode = this.sessionOf(workerId)?.connector_type === "external" ? "hijack" : requested;
    if (mode === "open" && this.store.isHijacked(state)) {
      return { ok: false, reason: "active_hijack" };
    }
    state.inputMode = mode;
    // Every caller of this is an authenticated route — the session routes and
    // the worker-control route, which requires `session.control.mode`. Reaching
    // here therefore means somebody *decided* the mode, and a later
    // `worker_hello` may raise it but never lower it back.
    state.inputModeSetByOperator = true;
    await this.router.broadcast(workerId, { type: "input_mode_changed", input_mode: mode, ts: this.#wallNow() });
    await this.router.broadcastHijackState(workerId);
    return mode === requested ? { ok: true } : { ok: true, effective: mode };
  }

  /**
   * Clear whatever is held on a worker and let it run again.
   *
   * The one release nobody asked for: it is what a session being opened to
   * everyone does to the lease that was gating it, and what a teardown does on
   * the way out. Reports whether anything was actually held, so a caller can
   * tell a release from a no-op.
   */
  async forceReleaseHijack(workerId: string): Promise<boolean> {
    const state = this.registry.get(workerId);
    if (state === undefined) {
      return false;
    }
    let owner = "server-forced";
    let held = false;
    if (state.hijackSession !== undefined) {
      owner = state.hijackSession.owner;
      state.hijackSession = undefined;
      held = true;
    }
    if (this.store.isDashboardHijackActive(state)) {
      state.hijackOwner = undefined;
      state.hijackOwnerExpiresAt = undefined;
      held = true;
    }
    if (!held) {
      return false;
    }
    const resume = { type: "control", action: "resume", owner, lease_s: 0, ts: this.#wallNow() };
    if (!(await this.sendWorker(workerId, resume))) {
      this.logger.warn({ worker_id: workerId }, "force_release_resume_unsent");
    }
    this.store.notifyHijackChanged(workerId, { enabled: false });
    await this.router.broadcastHijackState(workerId);
    return true;
  }

  /** Forget a worker that has no socket, no browsers and no lease. */
  async pruneIfIdle(workerId: string): Promise<void> {
    const state = this.registry.get(workerId);
    if (state === undefined) {
      return;
    }
    if (
      state.workerWs === undefined &&
      state.browsers.size === 0 &&
      state.hijackOwner === undefined &&
      state.hijackSession === undefined
    ) {
      this.registry.pop(workerId);
    }
  }

  /** Attach `socket` as the worker for `workerId`, and say whether a lease has run out with that. */
  joinWorker(workerId: string, socket: WorkerSocket, arrival?: number): boolean {
    const leaseEnded = this.connections.registerWorker(workerId, socket, arrival);
    if (this.sessionOf(workerId)?.connector_type === "external") {
      const state = this.registry.get(workerId) as WorkerTermState;
      state.inputMode = "hijack";
      state.inputModeSetByOperator = true;
    }
    this.resetTurn?.(workerId);
    this.report("session.registered", workerId, { metadata: { session_type: "worker" } });
    return leaseEnded;
  }

  /** Take the dashboard lease from `peer`, if it holds it. */
  async releaseDashboard(workerId: string, peer: BrowserPeer): Promise<{ ok: boolean; restActive: boolean }> {
    const released = await this.lease.tryReleaseWs(workerId, peer);
    if (released.ok) {
      this.report("hijack.released", workerId, { metadata: { hijack_type: "dashboard" } });
    }
    return released;
  }

  /** Attach `socket` as the worker for `workerId`, in `mode`, and say whether a lease has run out with that. */
  registerWorker(workerId: string, socket: WorkerSocket, mode: InputMode): boolean {
    const leaseEnded = this.joinWorker(workerId, socket);
    this.connections.setWorkerHello(workerId, mode);
    return leaseEnded;
  }
}
