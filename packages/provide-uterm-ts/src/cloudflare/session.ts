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
  isOutsider,
  type SocketIdentity,
  type SocketKind,
  socketKind,
} from "./attachment.ts";
import type { CloudflareConfig } from "./config.ts";
import { FlowController, type FlowDecision, PAUSE, RESUME } from "./flow-control.ts";
import { keptOf } from "./kept-output.ts";
import { seenFromOutside } from "./outsiders.ts";
import { KV_REFRESH_S, updateKvSession } from "./registry.ts";
import { resumeTokenFor } from "./resume-token.ts";
import { SessionEntry } from "./session-entry.ts";
import { isAShell } from "./session-id.ts";
import { broadcastHijackState, type HijackStateInput, hijackStateFrame } from "./session-io.ts";
import {
  type LifecycleAction,
  lifecycleStateAfter,
  onSocketClose,
  onSocketError,
  onSocketOpen,
  presenceSync,
} from "./session-lifecycle.ts";
import { SessionShell, SHELL_GENERATION } from "./session-shell.ts";
import { randomId, SessionState } from "./session-state.ts";
import { SocketRegistry, wsKey } from "./socket-registry.ts";
import type { SessionEvent } from "./store-records.ts";
import { finishTunnel } from "./tunnel-socket.ts";
import { WebhookDeliveries } from "./webhook-delivery.ts";
import { BROWSER_OWNER, controlFrame, isOpen, plainText, tellWorker, tryClose, trySend } from "./wire.ts";
import {
  type DurableObjectContext,
  monotonicNow,
  type RuntimeSocket,
  sleep,
  type WorkerEnv,
  wallNow,
} from "./workerd.ts";
import { frameForWire } from "./ws-send.ts";

/**
 * How many frames a browser may send in a second: that much input, and as much
 * of everything else. The hosted server's own default.
 */
export const BROWSER_FRAMES_PER_S = 300;

/** How long a browser may read nothing that is behind. The hosted server's own default for a connection that is idle. */
export const BROWSER_IDLE_S = 14_400;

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
  /** What stands in the place of a worker in a session that is a shell. */
  shell: SessionShell | undefined;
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
      room: config.limits.max_buffer_bytes,
      idleS: BROWSER_IDLE_S,
    });
    this.registry = new SocketRegistry(this.flow);
    const sockets = this.state.deleted ? [] : ctx.getWebSockets();
    for (const socket of sockets) {
      this.#recall(socket);
    }
    if (this.state.workerGeneration === SHELL_GENERATION && sockets.length > 0) {
      this.shell = new SessionShell(this, ctx.storage);
      this.state.lifecycle = "running";
      this.shell.goOn(this.state);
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

  /** Whether there is something behind the session: a worker, or its own shell. */
  get online(): boolean {
    return this.worker !== undefined || this.shell !== undefined;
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

  /** Have what the registry says of the session, which after a sleep nobody else knows. */
  async learnEntry(): Promise<void> {
    await this.entry.refresh(this.state.workerId, this.state.credentialsAt);
  }

  /** Whether this browser and the others learn of each other, as far as the entry was read. */
  meets(socket: RuntimeSocket): boolean {
    return this.entry.presence && !isOutsider(socket);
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
   * @param as Whether this worker is the agent of a tunnel, or this browser there to watch only.
   * @returns Whether it was taken. A worker is not when the session is hijacked
   *   and it cannot be told so.
   */
  async join(
    socket: RuntimeSocket,
    kind: SocketKind,
    role: BrowserRole,
    as: Pick<SocketIdentity, "tunnel" | "outsider" | "visitor"> = {},
  ): Promise<boolean> {
    this.#ctx.acceptWebSocket(socket);
    const { resume_enabled: resumeEnabled, resume_ttl_s: resumeTtlS } = this.config;
    const resumeToken = kind === "browser" && resumeEnabled ? resumeTokenFor(as.visitor) : undefined;
    this.attach(socket, kind, role, randomId(), { resumeToken, ...as });
    if (kind === "worker" && !this.#installWorker(socket, as)) {
      return false;
    }
    // Its shell starts once this browser was told of the session.
    const starts = kind === "browser" && isAShell(this.state.workerId) && !this.online;
    if (starts) {
      this.state.inputMode = "open";
    }
    const actions = onSocketOpen({
      role: kind,
      deleted: false,
      workerId: this.state.workerId,
      wsId: wsKey(socket),
      browserRole: role,
      workerCurrent: true,
      inputMode: this.state.inputMode,
      presence: this.meets(socket),
      workerOnline: this.online || starts,
      alreadyInitialized: false,
      resumeEnabled,
      resumeTtlS,
      resumeToken: resumeToken ?? "",
      lastSnapshot: starts ? undefined : this.state.snapshot,
      now: wallNow(),
    });
    if (kind === "worker") {
      this.state.lifecycle = "running";
    }
    await this.#carryOut(socket, actions);
    if (starts) {
      await this.startShell();
    }
    return true;
  }

  /** Start the shell of a session that is one, while somebody is there and it does not run. */
  async startShell(): Promise<void> {
    if (this.online || !isAShell(this.state.workerId) || this.browsers.length === 0) {
      return;
    }
    this.state.lifecycle = "running";
    this.publish({ type: "worker_connected", worker_id: this.state.workerId, ts: wallNow() });
    this.shell = new SessionShell(this, this.#ctx.storage);
    this.state.workerGeneration = SHELL_GENERATION;
    this.later(this.shell.start());
    this.state.wakeAt(wallNow() + KV_REFRESH_S);
    await this.updateRegistry(true);
  }

  /** End the shell, and whatever it is doing. */
  async #endShell(shell: SessionShell): Promise<void> {
    shell.stop();
    this.shell = undefined;
    this.state.workerGeneration = undefined;
    this.state.lifecycle = "stopped";
    this.publish({ type: "worker_disconnected", worker_id: this.state.workerId, ts: wallNow() });
    await this.updateRegistry(false);
  }

  /** Let a socket go, and everything that was its own. */
  async leave(socket: RuntimeSocket, event: "close" | "error" = "close"): Promise<void> {
    if (this.#gone.has(socket)) {
      return;
    }
    this.#gone.add(socket);
    const role = socketKind(socket);
    if (role === "browser" && !this.state.deleted) {
      await this.learnEntry();
    }
    const departure = {
      role,
      deleted: this.state.deleted,
      workerId: this.state.workerId,
      wsId: wsKey(socket),
      presence: this.meets(socket),
      heldHijack: this.holdsHijack(socket),
      resumeToken: this.registry.resumeTokens.get(wsKey(socket)),
      workerCurrent: role === "worker" && this.isCurrentWorker(socket),
      now: wallNow(),
    };
    if (departure.workerCurrent) {
      finishTunnel(this, socket);
    }
    this.state.lifecycle = lifecycleStateAfter(event, departure) ?? this.state.lifecycle;
    await this.#carryOut(socket, event === "close" ? onSocketClose(departure) : onSocketError(departure));
    if (this.shell !== undefined && this.browsers.length === 0) {
      // Something that repeats would keep the object awake for nobody.
      await this.#endShell(this.shell);
    }
  }

  /** Send the worker away, or end the shell. @returns Whether there was one. */
  async dropWorker(reason: string): Promise<boolean> {
    if (this.shell !== undefined) {
      await this.#endShell(this.shell);
      return true;
    }
    const { worker } = this;
    if (worker !== undefined) {
      tryClose(worker, 1001, reason);
      await this.leave(worker, "close");
    }
    return worker !== undefined;
  }

  /** End the session, for everybody and for good. */
  async delete(): Promise<void> {
    this.state.markDeleted();
    this.sendAway();
    // The Worker deletes the entry once this is over, and what comes after that would stay.
    await this.registryWritten();
  }

  /** Hang up on everybody, whose session is no more. */
  sendAway(): void {
    this.shell?.stop();
    this.shell = undefined;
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
  #installWorker(socket: RuntimeSocket, as: Pick<SocketIdentity, "tunnel">): boolean {
    const generation = randomId();
    this.attach(socket, "worker", "admin", `worker-${generation}`, { ...as, workerGeneration: generation });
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
    this.attach(socket, "browser", role, id, {
      resumeToken: this.registry.resumeTokens.get(id),
      hijackId,
      outsider: isOutsider(socket),
      visitor: attachmentFields(socket).visitor,
    });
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
    this.later(this.leave(socket, "error"));
  }

  /** Go on with something that nobody waits for. */
  later(work: Promise<unknown>): void {
    this.#ctx.waitUntil(work);
  }

  /** Send every browser a frame, as far as they keep up. */
  broadcast(frame: Record<string, unknown>, except?: RuntimeSocket): void {
    // Who gets output again needs the screen first, to which this is added.
    this.applyFlow();
    const message = frameForWire(frame);
    const { browsers } = this;
    const seen = browsers.some(isOutsider) ? seenFromOutside(String(frame.type), frame) : undefined;
    const fromOutside = seen && frameForWire(seen);
    const size = Buffer.byteLength(message);
    if (size > this.config.limits.max_buffer_bytes) {
      console.warn(`frame of ${size} bytes is over the buffer limit worker_id=${this.state.workerId}`);
      return;
    }
    for (const socket of browsers) {
      const its = isOutsider(socket) ? fromOutside : message;
      if (its !== undefined && socket !== except && this.#hasRoomFor(socket, frame.type)) {
        this.#sendBrowser(socket, its);
      }
    }
    this.applyFlow();
  }

  /**
   * Whether a browser is sent a frame. One that has not read by far too much is hung up on.
   *
   * Output that it is too slow for is left out. The screen that it is sent once
   * it has caught up stands for that.
   */
  #hasRoomFor(socket: RuntimeSocket, type: unknown): boolean {
    const id = wsKey(socket);
    const now = monotonicNow();
    if (this.flow.isLost(id, now)) {
      // It is told everything anew when it connects again.
      tryClose(socket, 1013, "reading too slowly");
      this.#dismiss(socket);
      return false;
    }
    return !(
      (type === "term" && this.flow.isCongested(id)) ||
      ((type === "term" || type === "snapshot") && this.flow.misses(id, now))
    );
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
    // What is known of the screen, which for a tunnel or a shell is all there
    // is. A worker is asked for how it is now.
    const { snapshot } = this.state;
    for (const socket of snapshot === undefined ? [] : this.browsers) {
      if (recovered.has(wsKey(socket))) {
        this.send(socket, snapshot as Record<string, unknown>);
      }
    }
    if (this.shell === undefined) {
      this.requestSnapshot();
    }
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
    const event = this.state.store.appendEvent(this.state.workerId, String(frame.type ?? "event"), keptOf(frame));
    this.broadcast(frame);
    this.later(this.#webhooks.fire(this.state.workerId, event));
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
    if (this.shell !== undefined) {
      this.later(this.shell.take(frame));
      return true;
    }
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
    if (!this.meets(socket)) {
      return;
    }
    const people = this.browsers.filter((other) => !isOutsider(other));
    const ids = this.registry.presenceIds({ exclude: socket, liveSockets: () => people });
    this.send(socket, presenceSync(ids, this.config, wallNow()));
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
