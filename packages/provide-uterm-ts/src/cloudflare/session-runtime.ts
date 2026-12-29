//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The Durable Object that a session lives in.
 *
 * Port of `provide.uterm.cloudflare.do.session_runtime`. It is found by the
 * session's id, so there is one of a session, and everybody who has to do with
 * it is connected to that one.
 *
 * The class carries the Python Worker's name and reads its tables, so that a
 * deployment can go from one to the other with its sessions.
 */

import { isTunnel, type SocketKind, socketKind } from "./attachment.ts";
import { type CloudflareConfig, configFromEnv } from "./config.ts";
import { isCrossSite, isStateChanging, isUpgrade, jsonResponse, notFound } from "./http.ts";
import { isAdmin } from "./jwt.ts";
import { requirePrincipal } from "./principal.ts";
import { KV_REFRESH_S, sessionKey } from "./registry.ts";
import { Session } from "./session.ts";
import { type Caller, callerOf, mayRead } from "./session-access.ts";
import {
  type SessionAuthContext,
  sessionAuthContext,
  shareRoleForRequest,
  type Visitor,
  workerOf,
} from "./session-auth.ts";
import { INVITE_REDEEM_PREFIX, lazyWorkerId } from "./session-fetch.ts";
import { isAShell, pathOf } from "./session-id.ts";
import { handleInternalRequest } from "./session-internal.ts";
import { handleMessage } from "./session-messages.ts";
import { handleSessionRequest } from "./session-routes.ts";
import { handleTunnelMessage } from "./tunnel-socket.ts";
import { tryClose } from "./wire.ts";
import { endLapsedLease, lookAfterRights, wakeFor } from "./withdrawal.ts";
import { type DurableObjectContext, type RuntimeSocket, type WorkerEnv, wallAt, wallNow } from "./workerd.ts";

/** The status of an answer that turns a request into a WebSocket. */
const SWITCHING_PROTOCOLS = 101;

/** Where the statuses begin that refuse something. */
const BAD_REQUEST = 400;

/** A close that has nothing to say. */
const NORMAL_CLOSURE = 1000;

/** The codes that say how a socket ended, and that no socket may send. */
const UNSENDABLE_CODES: ReadonlySet<number> = new Set([1005, 1006, 1015]);

/** What only workerd can do. */
interface WorkerdGlobals {
  WebSocketPair: new () => { 0: unknown; 1: RuntimeSocket };
}

/** Where the agent of a tunnel comes to. */
const TUNNEL_PREFIX = "/tunnel/";

/** What each path is a socket for. */
const SOCKET_PATHS: ReadonlyArray<readonly [string, SocketKind]> = [
  ["/ws/browser/", "browser"],
  ["/ws/worker/", "worker"],
  ["/ws/raw/", "raw"],
  [TUNNEL_PREFIX, "worker"],
];

/** Whoever is at the other end of a worker's socket. */
const AGENT: Omit<Caller, "visitor"> = {
  role: "admin",
  name: undefined,
  owner: false,
  guest: false,
  admin: false,
  there: true,
  outsider: false,
};

const forbidden = (): Response => jsonResponse({ error: "forbidden" }, 403);

/** Which kind of socket a path is for, if it is for one. */
function socketFor(path: string): SocketKind | undefined {
  return SOCKET_PATHS.find(([prefix]) => path.startsWith(prefix))?.[1];
}

/** A session. */
export class SessionRuntime {
  readonly #config: CloudflareConfig;
  readonly #session: Session;

  constructor(ctx: DurableObjectContext, env: WorkerEnv) {
    this.#config = configFromEnv(env);
    this.#session = new Session(ctx, env, this.#config);
  }

  /** Answer a request that the Worker passed on. */
  async fetch(request: Request): Promise<Response> {
    const { state, entry } = this.#session;
    state.name(lazyWorkerId(state.workerId, request.url));
    const url = new URL(request.url);
    const path = pathOf(request);
    const kind = isUpgrade(request.headers) ? socketFor(path) : undefined;

    if (path.startsWith(INVITE_REDEEM_PREFIX)) {
      return await handleInternalRequest(this.#session, request, path);
    }
    // Whoever is not let in changes nothing here, and learns nothing.
    await this.#session.learnEntry();
    const isAgent = kind === "worker" || kind === "raw";
    const agent = isAgent ? workerOf(request, this.#config, entry, wallNow()) : undefined;
    const refusal = isAgent ? this.#refuseAgent(agent) : await this.#admit(request);
    if (refusal !== undefined) {
      return refusal;
    }
    state.describe(entry);
    const caller = agent ? { ...AGENT, visitor: agent } : await callerOf(request, () => this.#auth());
    // Last, for until here somebody may still have deleted it.
    if (state.deleted || !caller.there) {
      return notFound(path);
    }
    // An upgrade is a GET, and it changes something all the same.
    if ((kind === "browser" || isStateChanging(request.method)) && isCrossSite(request)) {
      return jsonResponse({ error: "cross_site_blocked" }, 403);
    }
    if (kind === undefined) {
      const response = await handleSessionRequest({ session: this.#session, request, url, path, caller });
      if (response.status < BAD_REQUEST) {
        state.activate();
      }
      return response;
    }
    if (!mayRead(caller, state.meta)) {
      return forbidden();
    }
    state.activate();
    return await this.#upgrade(kind, caller, path.startsWith(TUNNEL_PREFIX));
  }

  /** Take a message off a socket. */
  async webSocketMessage(socket: RuntimeSocket, message: string | ArrayBuffer): Promise<void> {
    if (!this.#wake(socket)) {
      return;
    }
    const kind = socketKind(socket);
    if (kind === "worker" && !this.#session.isCurrentWorker(socket)) {
      this.#session.refuseWorker(socket);
      return;
    }
    if (kind === "raw") {
      if (Buffer.byteLength(message) > this.#config.limits.max_ws_message_bytes) {
        tryClose(socket, 1009, "message too large");
        return;
      }
      const data = typeof message === "string" ? message : Buffer.from(message).toString("latin1");
      await this.#session.exclusive(() => this.#session.typeIn(data));
      return;
    }
    if (isTunnel(socket)) {
      if (typeof message === "string") {
        tryClose(socket, 1003, "binary expected");
        return;
      }
      await handleTunnelMessage(this.#session, socket, new Uint8Array(message));
      return;
    }
    if (typeof message !== "string") {
      tryClose(socket, 1003, "text expected");
      return;
    }
    await handleMessage(this.#session, socket, message, kind);
  }

  /**
   * A socket was closed at its other end, which waits to hear that back.
   *
   * workerd does not answer for a socket that an object may sleep behind.
   */
  async webSocketClose(socket: RuntimeSocket, code: number): Promise<void> {
    tryClose(socket, UNSENDABLE_CODES.has(code) ? NORMAL_CLOSURE : code, "");
    await this.#session.leave(socket, "close");
  }

  /** A socket failed. */
  async webSocketError(socket: RuntimeSocket): Promise<void> {
    await this.#session.leave(socket, "error");
  }

  /**
   * End a lease that has run out, and say in the registry how things stand.
   *
   * That is said without a worker too: its leaving may not have been written.
   * Of a session that was deleted there is no lease, no worker and nothing to say.
   */
  async alarm(): Promise<void> {
    const session = this.#session;
    const { state } = session;
    const due = state.tunnelDue;
    if (due !== undefined) {
      if (wallNow() < due) state.wakeAt(due);
      else await session.exclusive(() => this.#expireTunnel(due));
      if (state.deleted) return;
    }
    if (await session.exclusive(() => endLapsedLease(session))) {
      await session.broadcastHijackState();
    }
    await lookAfterRights(session);
    const active = state.hijack.session;
    if (active !== undefined) {
      state.wakeAt(wallAt(active.leaseExpiresAt));
    }
    const connected = session.online;
    if (connected) {
      state.wakeAt(wallNow() + KV_REFRESH_S);
    }
    await session.updateRegistry(connected);
  }

  /** Serialize with installing an agent and wait for old updates before removing the entry. */
  async #expireTunnel(due: number): Promise<void> {
    const session = this.#session;
    const { state } = session;
    await session.registryWritten();
    if (state.tunnelDue !== due || state.workerGeneration !== undefined || session.online) return;
    try {
      await session.env.SESSION_REGISTRY?.delete(sessionKey(state.workerId));
    } catch {
      state.wakeAt(wallNow() + KV_REFRESH_S);
      return;
    }
    await session.delete();
  }

  /** Get ready for a message. @returns Whether there is a session left. */
  #wake(socket: RuntimeSocket): boolean {
    const { state } = this.#session;
    if (state.deleted) {
      tryClose(socket, 1001, "session deleted");
      return false;
    }
    state.activate();
    return true;
  }

  /** What a decision about a caller is made from. */
  #auth(): SessionAuthContext {
    const { state, entry } = this.#session;
    return sessionAuthContext(state.workerId, this.#config, entry, state.meta);
  }

  /** The answer for a worker that is not let in, or nothing. */
  #refuseAgent(agent: Visitor | undefined): Response | undefined {
    if (agent === undefined) {
      return jsonResponse({ error: "worker authentication required" }, 403);
    }
    // Whoever connects as a worker did not say who they are.
    return isAShell(this.#session.state.workerId) ? forbidden() : undefined;
  }

  /** The answer for a caller who is not let in, or nothing. */
  async #admit(request: Request): Promise<Response | undefined> {
    // No link opens a shell.
    if (shareRoleForRequest(request, this.#auth(), wallNow()) !== undefined) {
      return undefined;
    }
    const { principal, refusal } = await requirePrincipal(request, this.#config.jwt);
    if (refusal !== undefined) {
      return refusal;
    }
    // One reaches the whole deployment, so an admin of a session or a tenant is not enough.
    return isAShell(this.#session.state.workerId) && !isAdmin(principal) ? forbidden() : undefined;
  }

  /** Answer with the other end of a socket that is taken in here. */
  async #upgrade(kind: SocketKind, { role, outsider, visitor }: Caller, tunnel: boolean): Promise<Response> {
    const { WebSocketPair } = globalThis as unknown as WorkerdGlobals;
    const { 0: client, 1: server } = new WebSocketPair();
    wakeFor(this.#session, visitor);
    if (!(await this.#session.join(server, kind, role, { tunnel, outsider, visitor: JSON.stringify(visitor) }))) {
      return jsonResponse({ error: "worker replacement rejected" }, 409);
    }
    if (kind === "worker") {
      this.#session.state.wakeAt(wallNow() + KV_REFRESH_S);
    }
    return new Response(null, { status: SWITCHING_PROTOCOLS, webSocket: client } as ResponseInit);
  }
}
