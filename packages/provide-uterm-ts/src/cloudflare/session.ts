//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A session's connections, and everything that goes over them.
 *
 * Port of the socket half of `provide.uterm.cloudflare.do.session_runtime.io`
 * and of `.lifecycle`.
 *
 * What an arriving or departing socket causes is decided in
 * `session-lifecycle.ts`; here it is done. workerd tells an object about a
 * message, a close and a failure, but not that a socket has opened, so a socket
 * is taken in where it is accepted.
 *
 * A send either works at once or throws. So what is decided and sent in one go
 * cannot be overtaken, and {@link Session.exclusive} is for what has to wait
 * for something in between.
 */

import type { HijackSession } from "../hub/index.ts";
import { TokenBucket } from "../ratelimit/ratelimit.ts";
import {
  attachmentFields,
  type BrowserRole,
  browserRole,
  encodeAttachment,
  isTunnel,
  type SocketIdentity,
  type SocketKind,
  socketKind,
} from "./attachment.ts";
import type { CloudflareConfig } from "./config.ts";
import { FlowController, type FlowDecision, PAUSE, RESUME } from "./flow-control.ts";
import { KV_REFRESH_S, updateKvSession } from "./registry.ts";
import { SessionEntry } from "./session-entry.ts";
import { broadcastHijackState, type HijackStateInput, hijackStateFrame } from "./session-io.ts";
import {
  type LifecycleAction,
  lifecycleStateAfter,
  onSocketClose,
  onSocketError,
  onSocketOpen,
} from "./session-lifecycle.ts";
import { randomId, SessionState } from "./session-state.ts";
import { SocketRegistry, wsKey } from "./socket-registry.ts";
import type { SessionEvent } from "./store-records.ts";
import { frameForTunnel } from "./tunnel-socket.ts";
import { WebhookDeliveries } from "./webhook-delivery.ts";
import {
  type DurableObjectContext,
  monotonicNow,
  type RuntimeSocket,
  sleep,
  type WorkerEnv,
  wallNow,
} from "./workerd.ts";
import { frameForWire } from "./ws-send.ts";

/** How many random bytes a resume token is made of. */
export const RESUME_TOKEN_BYTES = 32;

/**
 * How many frames a browser may send in a second: that much input, and as much
 * of everything else. The hosted server's own default.
 */
export const BROWSER_FRAMES_PER_S = 300;

/** What the owner of a browser's lease begins with. */
export const BROWSER_OWNER = "browser:";

/** `readyState` of a socket that is open. */
const OPEN = 1;

/** Tells a worker not to come back: the two would go on throwing each other out. */
const TAKEN_OVER = 4409;

/** What a browser is counted against. */
interface BrowserLimits {
  input: TokenBucket;
  control: TokenBucket;
}

/** The connections of one session. */
export class Session {
  readonly state: SessionState;
  readonly entry: SessionEntry;
  readonly config: CloudflareConfig;
  readonly registry: SocketRegistry;
  readonly flow: FlowController;
  readonly #ctx: DurableObjectContext;
  readonly env: WorkerEnv;
  readonly #webhooks: WebhookDeliveries;
  /** Sockets that left, which the runtime may go on listing. */
  readonly #gone = new WeakSet<RuntimeSocket>();
  readonly #limits = new WeakMap<RuntimeSocket, BrowserLimits>();
  /** Whether somebody looks after a worker that waits. */
  #watching = false;
  #turn: Promise<unknown> = Promise.resolve();
  #registryWrites: Promise<void> = Promise.resolve();

  constructor(ctx: DurableObjectContext, env: WorkerEnv, config: CloudflareConfig) {
    this.#ctx = ctx;
    this.env = env;
    this.config = config;
    this.state = new SessionState(ctx, config);
    this.#webhooks = new WebhookDeliveries(env, this.state.store);
    this.entry = new SessionEntry(env.SESSION_REGISTRY);
    this.flow = new FlowController({
      highWater: config.limits.backpressure_high_water_bytes,
      lowWater: config.limits.backpressure_low_water_bytes,
      ackGraceS: config.limits.backpressure_ack_grace_s,
    });
    this.registry = new SocketRegistry(this.flow);
    for (const socket of this.state.deleted ? [] : ctx.getWebSockets()) {
      this.#recall(socket);
    }
  }

  /** Take up a socket again that was open before this runtime was started. */
  #recall(socket: RuntimeSocket): void {
    const kind = socketKind(socket);
    if (kind === "worker" && !this.isCurrentWorker(socket)) {
      return;
    }
    this.registry.register(socket, kind);
    if (kind === "worker") {
      this.state.lifecycle = "running";
      return;
    }
    const { resume_token: token, hijack_id: hijackId } = attachmentFields(socket);
    if (token !== undefined) {
      this.registry.resumeTokens.set(wsKey(socket), token);
    }
    // Both have to agree: the lease may since have gone to somebody else.
    const active = this.state.hijack.session;
    if (active !== undefined && active.hijackId === hijackId && active.owner === this.ownerOf(socket)) {
      this.registry.hijackOwners.set(wsKey(socket), hijackId);
    }
  }

  /** Do one thing after the other, where each may have to wait for something. */
  exclusive<T>(work: () => Promise<T>): Promise<T> {
    const result = this.#turn.then(work);
    this.#turn = result.catch(() => undefined);
    return result;
  }

  // ---------------------------------------------------------------------
  // Who is connected
  // ---------------------------------------------------------------------

  /** The worker, if one is attached. */
  get worker(): RuntimeSocket | undefined {
    return this.registry.worker as RuntimeSocket | undefined;
  }

  /** The browsers that are still there. */
  get browsers(): RuntimeSocket[] {
    return this.#ctx
      .getWebSockets()
      .filter((socket) => !this.#gone.has(socket) && socketKind(socket) === "browser" && isOpen(socket));
  }

  /** What a browser may do. */
  roleOf(socket: RuntimeSocket): BrowserRole {
    return browserRole(socket, { mode: this.config.jwt.mode });
  }

  /**
   * Whom a lease belongs to that a browser takes.
   *
   * What it may come back with, so that it is still its own when it does.
   */
  ownerOf(socket: RuntimeSocket): string {
    const id = wsKey(socket);
    return `${BROWSER_OWNER}${this.registry.resumeTokens.get(id) ?? id}`;
  }

  /** The lease of the hijack, if this is the browser that holds it. */
  leaseOf(socket: RuntimeSocket): HijackSession | undefined {
    const active = this.state.hijack.session;
    return this.registry.hijackOwners.get(wsKey(socket)) === active?.hijackId ? active : undefined;
  }

  /** Whether this browser holds the hijack. */
  holdsHijack(socket: RuntimeSocket): boolean {
    return this.leaseOf(socket) !== undefined;
  }

  /** Whether this is the worker that is listened to. */
  isCurrentWorker(socket: RuntimeSocket): boolean {
    const generation = attachmentFields(socket).worker_generation;
    return generation !== undefined && generation === this.state.workerGeneration;
  }

  /** Whether a browser may send another frame just now. */
  allows(socket: RuntimeSocket, kind: keyof BrowserLimits): boolean {
    let limits = this.#limits.get(socket);
    if (limits === undefined) {
      limits = { input: new TokenBucket(BROWSER_FRAMES_PER_S), control: new TokenBucket(BROWSER_FRAMES_PER_S) };
      this.#limits.set(socket, limits);
    }
    return limits[kind].allow();
  }

  // ---------------------------------------------------------------------
  // Arriving and leaving
  // ---------------------------------------------------------------------

  /**
   * Accept a socket and tell it, and everybody else, what it is there for.
   *
   * @param tunnel Whether this worker is the agent of a tunnel.
   * @returns Whether it was taken. A worker is not when the session is hijacked
   *   and it cannot be told so.
   */
  async join(socket: RuntimeSocket, kind: SocketKind, role: BrowserRole, tunnel = false): Promise<boolean> {
    this.#ctx.acceptWebSocket(socket);
    const { resume_enabled: resumeEnabled, resume_ttl_s: resumeTtlS } = this.config;
    const resumeToken = kind === "browser" && resumeEnabled ? randomId(RESUME_TOKEN_BYTES) : undefined;
    this.attach(socket, kind, role, randomId(), { resumeToken });
    if (kind === "worker" && !this.#installWorker(socket, tunnel)) {
      return false;
    }
    const actions = onSocketOpen({
      role: kind,
      deleted: false,
      workerId: this.state.workerId,
      wsId: wsKey(socket),
      browserRole: role,
      workerCurrent: true,
      inputMode: this.state.inputMode,
      presence: this.entry.presence,
      workerOnline: this.worker !== undefined,
      alreadyInitialized: false,
      resumeEnabled,
      resumeTtlS,
      resumeToken: resumeToken ?? "",
      lastSnapshot: this.state.snapshot,
      now: wallNow(),
    });
    if (kind === "worker") {
      this.state.lifecycle = "running";
    }
    await this.#carryOut(socket, actions);
    return true;
  }

  /** Let a socket go, and everything that was its own. */
  async leave(socket: RuntimeSocket, event: "close" | "error"): Promise<void> {
    if (this.#gone.has(socket)) {
      return;
    }
    this.#gone.add(socket);
    const role = socketKind(socket);
    const departure = {
      role,
      deleted: this.state.deleted,
      workerId: this.state.workerId,
      wsId: wsKey(socket),
      presence: this.entry.presence,
      heldHijack: this.holdsHijack(socket),
      resumeToken: this.registry.resumeTokens.get(wsKey(socket)),
      workerCurrent: role === "worker" && this.isCurrentWorker(socket),
      now: wallNow(),
    };
    this.state.lifecycle = lifecycleStateAfter(event, departure) ?? this.state.lifecycle;
    await this.#carryOut(socket, event === "close" ? onSocketClose(departure) : onSocketError(departure));
  }

  /** Send the worker away. @returns Whether there was one. */
  async dropWorker(reason: string): Promise<boolean> {
    const { worker } = this;
    if (worker !== undefined) {
      tryClose(worker, 1001, reason);
      await this.leave(worker, "close");
    }
    return worker !== undefined;
  }

  /** End the session, for everybody and for good. */
  delete(): void {
    this.state.markDeleted();
    for (const socket of this.#ctx.getWebSockets()) {
      this.#gone.add(socket);
      this.registry.remove(socket);
      tryClose(socket, 1001, "session deleted");
    }
    this.registry.worker = undefined;
  }

  /** Do what was decided about a socket. */
  async #carryOut(socket: RuntimeSocket, actions: readonly LifecycleAction[]): Promise<void> {
    for (const action of actions) {
      switch (action.kind) {
        case "restore_browser_identity":
          this.registry.register(socket, "browser");
          break;
        case "register_socket":
          this.registry.register(socket, action.role);
          break;
        case "create_resume_token":
          // Nothing else would ever take away the ones nobody came back with.
          this.state.store.cleanupExpiredTokens();
          this.state.store.createResumeToken(action.token, action.worker_id, action.role, action.ttl);
          this.registry.resumeTokens.set(wsKey(socket), action.token);
          break;
        case "send":
          this.send(socket, action.frame);
          break;
        case "send_text":
          this.#sendRaw(socket, action.text);
          break;
        case "presence_sync":
          this.#sendPresence(socket);
          break;
        case "send_hijack_state":
          this.send(socket, { ...this.hijackState(socket) });
          break;
        case "tell_worker_flow":
          // What it was told before may hold no longer.
          this.#tellFlow(this.flow.paused ? PAUSE : RESUME);
          break;
        case "broadcast_browsers":
          this.broadcast(action.frame);
          break;
        case "broadcast_worker_frame":
          this.publish(action.frame);
          break;
        case "broadcast_hijack_state":
          await this.broadcastHijackState();
          break;
        case "mark_resume_hijack_owner":
          this.state.store.markResumeHijackOwner(action.token, action.owner);
          break;
        case "remove_browser_socket":
          await this.#removeBrowser(socket, action.released);
          break;
        case "unregister_worker_socket":
          if (action.current) {
            this.registry.worker = undefined;
            this.state.workerGeneration = undefined;
          }
          break;
        case "remove_socket":
          this.registry.remove(socket);
          break;
        case "update_kv":
          await this.updateRegistry(action.connected);
          break;
      }
    }
  }

  /** Forget a browser, and give up the hijack it held. */
  async #removeBrowser(socket: RuntimeSocket, held: boolean): Promise<void> {
    if (held) {
      await this.exclusive(async () => {
        const active = this.leaseOf(socket);
        if (active !== undefined) {
          await this.endHijack(active.hijackId, "browser_disconnected");
        }
      });
    }
    this.registry.remove(socket);
    // It may have been the one that the worker was waiting for.
    this.applyFlow();
  }

  /** Make this the worker that is listened to, in the place of any other. */
  #installWorker(socket: RuntimeSocket, tunnel: boolean): boolean {
    const generation = randomId();
    this.attach(socket, "worker", "admin", `worker-${generation}`, { workerGeneration: generation, tunnel });
    const active = this.state.hijack.session;
    if (active !== undefined) {
      const lease = Math.max(1, Math.trunc(active.leaseExpiresAt - monotonicNow()));
      // Before it counts as the worker: a new one is not paused yet, and what
      // it does until it is would be nobody's.
      if (!tellWorker(socket, controlFrame("pause", active.owner, lease))) {
        tryClose(socket, 1011, "failed to restore active lease");
        return false;
      }
    }
    const before = this.worker;
    this.registry.register(socket, "worker");
    this.state.workerGeneration = generation;
    if (before !== undefined) {
      this.refuseWorker(before);
    }
    return true;
  }

  /** Close the socket of a worker that is not listened to. */
  refuseWorker(socket: RuntimeSocket): void {
    if (this.state.workerGeneration === undefined) {
      tryClose(socket, 1008, "stale worker generation");
    } else {
      tryClose(socket, TAKEN_OVER, "another connection of this worker took over");
    }
  }

  /** Write down on a socket what it is. */
  attach(
    socket: RuntimeSocket,
    kind: SocketKind,
    role: BrowserRole,
    socketId: string,
    more: Omit<SocketIdentity, "kind" | "role" | "workerId" | "socketId">,
  ): void {
    socket.serializeAttachment(encodeAttachment({ kind, role, workerId: this.state.workerId, socketId, ...more }));
  }

  /** Record that a browser holds a hijack, or that it holds none. */
  setHijackOwner(socket: RuntimeSocket, hijackId: string | undefined, role = this.roleOf(socket)): void {
    const id = wsKey(socket);
    if (hijackId === undefined) {
      this.registry.hijackOwners.delete(id);
    } else {
      this.registry.hijackOwners.set(id, hijackId);
    }
    this.attach(socket, "browser", role, id, { resumeToken: this.registry.resumeTokens.get(id), hijackId });
  }

  /** End a hijack and let the worker go on. */
  async endHijack(hijackId: string, owner: string): Promise<boolean> {
    this.state.hijack.release(hijackId);
    this.state.clearLease();
    return await this.controlWorker("resume", owner, 0);
  }

  // ---------------------------------------------------------------------
  // Sending
  // ---------------------------------------------------------------------

  /** Send a browser one frame. A browser that cannot take it has left. */
  send(socket: RuntimeSocket, frame: Record<string, unknown>): void {
    this.#sendBrowser(socket, frameForWire(frame));
  }

  #sendBrowser(socket: RuntimeSocket, message: string): void {
    if (trySend(socket, message)) {
      // Counted as the browser counts what it acknowledges.
      this.flow.onSent(wsKey(socket), Buffer.byteLength(message, "utf-8"));
    } else {
      this.#dismiss(socket);
    }
  }

  /** Send plain text to a socket that takes no frames. */
  #sendRaw(socket: RuntimeSocket, text: string): void {
    if (!trySend(socket, text)) {
      this.#dismiss(socket);
    }
  }

  /** Let a socket go that failed, once what is going on is done. */
  #dismiss(socket: RuntimeSocket): void {
    this.#ctx.waitUntil(this.leave(socket, "error"));
  }

  /** Send every browser a frame, as far as they keep up. */
  broadcast(frame: Record<string, unknown>, except?: RuntimeSocket): void {
    // Who gets output again needs the screen first, to which this is added.
    this.applyFlow();
    const message = frameForWire(frame);
    const size = Buffer.byteLength(message);
    if (size > this.config.limits.max_buffer_bytes) {
      console.warn(`frame of ${size} bytes is over the buffer limit worker_id=${this.state.workerId}`);
      return;
    }
    for (const socket of this.browsers) {
      // Output a browser is too slow for is left out; the screen it is sent
      // once it has caught up stands for it.
      if (socket === except || (frame.type === "term" && this.flow.isCongested(wsKey(socket)))) {
        continue;
      }
      this.#sendBrowser(socket, message);
    }
    this.applyFlow();
  }

  /** Tell the worker to hold or go on, and refresh whoever has caught up. */
  applyFlow(): void {
    const decision = this.flow.decide(monotonicNow());
    if (decision !== undefined) {
      this.#tellFlow(decision);
    }
    if (this.flow.paused && !this.#watching) {
      // The object stays awake for as long as this waits.
      void this.#watchFlow();
    }
    const recovered = this.flow.takeRecovered();
    if (recovered.size === 0) {
      return;
    }
    // What is known of the screen, which for a tunnel is all there is. The
    // worker is asked for how it is now.
    const { snapshot } = this.state;
    for (const socket of snapshot === undefined ? [] : this.browsers) {
      if (recovered.has(wsKey(socket))) {
        this.send(socket, snapshot as Record<string, unknown>);
      }
    }
    this.requestSnapshot();
  }

  /** Tell the worker whether to wait. */
  #tellFlow(decision: NonNullable<FlowDecision>): void {
    this.sendWorker({ type: "control", action: decision === PAUSE ? "flow_pause" : "flow_resume", ts: wallNow() });
  }

  /** Look again while the worker waits: it says nothing then, and nor does who fell silent. */
  async #watchFlow(): Promise<void> {
    this.#watching = true;
    while (this.flow.paused) {
      await sleep(this.config.limits.backpressure_ack_grace_s * 1000);
      this.applyFlow();
    }
    this.#watching = false;
  }

  /** Ask the worker for the whole screen. */
  requestSnapshot(): void {
    this.sendWorker({ type: "snapshot_req", req_id: crypto.randomUUID(), ts: wallNow() });
  }

  /** Ask the worker what it makes of the screen. @returns Whether there is one that was asked. */
  requestAnalysis(): boolean {
    return this.sendWorker({ type: "analyze_req", req_id: crypto.randomUUID(), ts: wallNow() });
  }

  /** Record what the worker said, and pass it on to whoever is watching or asked for it. */
  publish(frame: Record<string, unknown>): SessionEvent {
    const event = this.state.store.appendEvent(this.state.workerId, String(frame.type ?? "event"), frame);
    this.broadcast(frame);
    this.#ctx.waitUntil(this.#webhooks.fire(this.state.workerId, event));
    const text = plainText(frame);
    if (text !== undefined) {
      for (const socket of [...this.registry.raw.values()] as RuntimeSocket[]) {
        this.#sendRaw(socket, text);
      }
    }
    return event;
  }

  /** Send the worker a frame, if there is one that takes it. */
  sendWorker(frame: Record<string, unknown>): boolean {
    const worker = this.worker;
    if (worker === undefined) {
      return false;
    }
    if (tellWorker(worker, frame)) {
      return true;
    }
    tryClose(worker, 1011, "worker send failed");
    this.#dismiss(worker);
    return false;
  }

  /** Have the worker pause, step or go on. */
  async controlWorker(action: "pause" | "step" | "resume", owner: string, leaseS: number): Promise<boolean> {
    return this.sendWorker(controlFrame(action, owner, leaseS));
  }

  /** Type into the session. */
  async typeIn(data: string): Promise<boolean> {
    return this.sendWorker({ type: "input", data });
  }

  // ---------------------------------------------------------------------
  // Telling where things stand
  // ---------------------------------------------------------------------

  /** Where the hijack stands, for one browser. */
  hijackState(socket: RuntimeSocket): ReturnType<typeof hijackStateFrame> {
    return hijackStateFrame({
      ...this.#hijackNow(),
      browserHijackId: this.registry.hijackOwners.get(wsKey(socket)),
    });
  }

  #hijackNow(): Omit<HijackStateInput, "browserHijackId"> {
    return {
      session: this.state.hijack.session,
      inputMode: this.state.inputMode,
      now: wallNow(),
      monotonic: monotonicNow(),
    };
  }

  /** Tell every browser where the hijack stands. */
  async broadcastHijackState(): Promise<void> {
    const byId = new Map(this.browsers.map((socket) => [wsKey(socket), socket]));
    const targets = [...byId.keys()].map((wsId) => ({ wsId, hijackId: this.registry.hijackOwners.get(wsId) }));
    await broadcastHijackState(targets, this.#hijackNow(), async (wsId, frame) => {
      this.send(byId.get(wsId) as RuntimeSocket, { ...frame });
    });
  }

  /** Tell an arriving browser who else is there. */
  #sendPresence(socket: RuntimeSocket): void {
    if (!this.entry.presence) {
      return;
    }
    const ids = this.registry.presenceIds({ exclude: socket, liveSockets: () => this.browsers });
    this.send(socket, {
      type: "presence_sync",
      users: ids.map((id) => ({ user_id: id })),
      config: {
        auto_transfer_idle_s: this.config.deckmux_auto_transfer_idle_s,
        keystroke_queue: this.config.deckmux_keystroke_queue,
      },
      ts: wallNow(),
    });
  }

  /**
   * Write to the registry whether the session has a worker.
   *
   * What the session is goes along, so that has to be known: written from an
   * assumption, it would stand in the place of what the registry really has.
   * The alarm writes it if that does not work now.
   *
   * @param connected Null leaves it as it is there.
   */
  async updateRegistry(connected: boolean | null): Promise<void> {
    // One after the other, so that what was said last is what stays.
    this.#registryWrites = this.#registryWrites.then(() => this.#writeRegistry(connected));
    await this.registryWritten();
  }

  /** Wait for whatever is on its way to the registry. */
  async registryWritten(): Promise<void> {
    await this.#registryWrites;
  }

  async #writeRegistry(connected: boolean | null): Promise<void> {
    const { state } = this;
    const done = await updateKvSession(this.env, this.state.workerId, {
      connected,
      hijacked: this.state.hijack.session !== undefined,
      input_mode: this.state.inputMode,
      recording_available: this.state.store.currentEventSeq(this.state.workerId) > 0,
      meta: this.state.meta,
      // Asked for once the entry was read. The tokens may have been changed meanwhile.
      get credentials_at() {
        return state.credentialsAt;
      },
      // A deleted session's is not to come back.
      still: () => !this.state.deleted,
    });
    if (!done) {
      this.state.wakeAt(wallNow() + KV_REFRESH_S);
    }
  }
}

/** Whether a socket can still be sent something. */
function isOpen(socket: RuntimeSocket): boolean {
  return socket.readyState === undefined || socket.readyState === OPEN;
}

/** Send, and say whether that worked. */
function trySend(socket: RuntimeSocket, message: string | Uint8Array): boolean {
  try {
    socket.send(message);
    return true;
  } catch {
    return false;
  }
}

/** Send a worker a frame, the way it speaks. One that it has no use for is as good as sent. */
function tellWorker(worker: RuntimeSocket, frame: Record<string, unknown>): boolean {
  const message = isTunnel(worker) ? frameForTunnel(frame) : frameForWire(frame);
  return message === undefined || trySend(worker, message);
}

/** Close a socket that may be closed already. */
export function tryClose(socket: RuntimeSocket, code: number, reason: string): void {
  try {
    socket.close(code, reason);
  } catch {
    // It is gone, which is what was asked for.
  }
}

/**
 * A control frame for the worker.
 *
 * A browser's lease is in the name of its resume token. The worker is told that
 * it is a browser's, and not what that browser could be resumed with.
 */
function controlFrame(action: string, owner: string, leaseS: number): Record<string, unknown> {
  const shown = owner.startsWith(BROWSER_OWNER) ? BROWSER_OWNER.slice(0, -1) : owner;
  return { type: "control", action, owner: shown, lease_s: leaseS, ts: wallNow() };
}

/** What a plain terminal is shown of a frame, if anything. */
function plainText(frame: Record<string, unknown>): string | undefined {
  switch (frame.type) {
    case "term":
      return String(frame.data);
    case "snapshot":
      return String(frame.screen);
    case "worker_connected":
      return "\r\n[worker connected]\r\n";
    case "worker_disconnected":
      return "\r\n[worker disconnected]\r\n";
    default:
      return undefined;
  }
}
