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

import { digestsMatch } from "../serverauth/digests.ts";
import { verifyToken } from "../serverauth/token-hash.ts";
import { type BrowserRole, type SocketKind, socketKind, socketWorkerId } from "./attachment.ts";
import { type CloudflareConfig, configFromEnv } from "./config.ts";
import { isCrossSite, isUpgrade, jsonResponse, notFound } from "./http.ts";
import { extractBearerOrCookie } from "./jwt.ts";
import { decodeJwt } from "./jwt-verify.ts";
import { requirePrincipal } from "./principal.ts";
import { KV_REFRESH_S } from "./registry.ts";
import { Session, tryClose } from "./session.ts";
import {
  browserRoleForRequest,
  browserSubjectForRequest,
  type SessionAuthContext,
  shareRoleForRequest,
} from "./session-auth.ts";
import { lazyWorkerId, UNKNOWN_WORKER_ID } from "./session-fetch.ts";
import { monoToWall } from "./session-io.ts";
import { handleMessage } from "./session-messages.ts";
import { type DurableObjectContext, monotonicNow, type RuntimeSocket, type WorkerEnv, wallNow } from "./workerd.ts";

/** The status of an answer that turns a request into a WebSocket. */
const SWITCHING_PROTOCOLS = 101;

/** A close that has nothing to say. */
const NORMAL_CLOSURE = 1000;

/** The codes that say how a socket ended, and that no socket may send. */
const UNSENDABLE_CODES: ReadonlySet<number> = new Set([1005, 1006, 1015]);

/** What only workerd can do. */
interface WorkerdGlobals {
  WebSocketPair: new () => { 0: unknown; 1: RuntimeSocket };
}

/** What each path is a socket for. */
const SOCKET_PATHS: ReadonlyArray<readonly [string, SocketKind]> = [
  ["/ws/browser/", "browser"],
  ["/ws/worker/", "worker"],
  ["/ws/raw/", "raw"],
];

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
    if (state.workerId === UNKNOWN_WORKER_ID) {
      this.#name(lazyWorkerId(state.workerId, request.url));
    }
    const path = new URL(request.url).pathname;
    const kind = isUpgrade(request.headers) ? socketFor(path) : undefined;

    // Whoever is not let in changes nothing here, and learns nothing.
    await entry.refresh(state.workerId);
    const refusal = await this.#admit(request, kind);
    if (refusal !== undefined) {
      return refusal;
    }
    if (state.deleted || kind === undefined) {
      return notFound(path);
    }
    state.activate();
    state.describe(entry);
    if (kind !== "browser") {
      return await this.#upgrade(kind, "admin");
    }
    const role = await this.#browserRole(request);
    return typeof role === "string" ? await this.#upgrade(kind, role) : role;
  }

  /** Take a message off a socket. */
  async webSocketMessage(socket: RuntimeSocket, message: string | ArrayBuffer): Promise<void> {
    if (!this.#wake(socket)) {
      return;
    }
    const kind = socketKind(socket);
    if (kind === "worker" && !this.#session.isCurrentWorker(socket)) {
      tryClose(socket, 1008, "stale worker generation");
      return;
    }
    const size = typeof message === "string" ? Buffer.byteLength(message, "utf-8") : message.byteLength;
    if (kind === "raw") {
      if (size > this.#config.limits.max_ws_message_bytes) {
        tryClose(socket, 1009, "message too large");
        return;
      }
      const data = typeof message === "string" ? message : Buffer.from(message).toString("latin1");
      await this.#session.exclusive(() => this.#session.typeIn(data));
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
    this.#wake(socket);
    tryClose(socket, UNSENDABLE_CODES.has(code) ? NORMAL_CLOSURE : code, "");
    await this.#session.leave(socket, "close");
  }

  /** A socket failed. */
  async webSocketError(socket: RuntimeSocket): Promise<void> {
    this.#wake(socket);
    await this.#session.leave(socket, "error");
  }

  /** End a lease that has run out, and keep the registry's entry fresh. */
  async alarm(): Promise<void> {
    const session = this.#session;
    const { state } = session;
    if (state.deleted) {
      return;
    }
    const expired = await session.exclusive(async () => {
      const lease = state.hijack.takeExpired();
      if (lease !== undefined) {
        await session.endHijack(lease.hijackId, "lease_expired");
      }
      return lease;
    });
    if (expired !== undefined) {
      await session.broadcastHijackState();
    }
    const active = state.hijack.session;
    const wakeups =
      active === undefined ? [] : [monoToWall(active.leaseExpiresAt, wallNow(), monotonicNow()) as number];
    if (session.worker !== undefined) {
      await session.updateRegistry(true);
      wakeups.push(wallNow() + KV_REFRESH_S);
    }
    if (wakeups.length > 0) {
      state.wakeAt(Math.min(...wakeups));
    }
  }

  /** Learn which session this is, and take up what is still connected to it. */
  #name(workerId: string): void {
    if (workerId !== UNKNOWN_WORKER_ID) {
      this.#session.state.name(workerId);
      this.#session.recall();
    }
  }

  /** Get ready for a socket's event. @returns Whether there is a session left. */
  #wake(socket: RuntimeSocket): boolean {
    const { state } = this.#session;
    if (state.workerId === UNKNOWN_WORKER_ID) {
      this.#name(socketWorkerId(socket, state.workerId));
    }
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
    return {
      workerId: state.workerId,
      jwt: this.#config.jwt,
      controlTokenHash: entry.controlTokenHash,
      shareTokenHash: entry.shareTokenHash,
      expiresAt: entry.expiresAt,
      issuedIp: entry.issuedIp,
      ipBinding: this.#config.tunnel_ip_binding,
      owner: state.meta.owner ?? undefined,
    };
  }

  /** The answer for a caller who is not let in, or nothing. */
  async #admit(request: Request, kind: SocketKind | undefined): Promise<Response | undefined> {
    if (kind === "worker" || kind === "raw") {
      return this.#isWorker(request) ? undefined : jsonResponse({ error: "worker authentication required" }, 403);
    }
    if (shareRoleForRequest(request, this.#auth(), wallNow()) !== undefined) {
      return undefined;
    }
    return (await requirePrincipal(request, this.#config.jwt)).refusal;
  }

  /** Whether a request carries the deployment's worker token, or this tunnel's. */
  #isWorker(request: Request): boolean {
    const token = extractBearerOrCookie(request);
    if (token === undefined) {
      return false;
    }
    const tunnelHash = this.#session.entry.workerTokenHash;
    return (
      digestsMatch(token, this.#config.worker_bearer_token as string) ||
      (tunnelHash !== undefined && verifyToken(token, tunnelHash))
    );
  }

  /** The role a browser is connected with, or the answer for one that may not watch. */
  async #browserRole(request: Request): Promise<BrowserRole | Response> {
    // An upgrade is a GET, which no other check for another site's pages sees.
    if (isCrossSite(request)) {
      return jsonResponse({ error: "cross_site_blocked" }, 403);
    }
    const context = this.#auth();
    const role = (await browserRoleForRequest(request, context, decodeJwt, wallNow())) as BrowserRole;
    const { visibility } = this.#session.state.meta;
    if (visibility === "public" || role === "admin" || (visibility === "operator" && role === "operator")) {
      return role;
    }
    const subject = await browserSubjectForRequest(request, context, decodeJwt);
    if (subject !== undefined && subject === context.owner) {
      return role;
    }
    return jsonResponse({ error: "forbidden" }, 403);
  }

  /** Answer with the other end of a socket that is taken in here. */
  async #upgrade(kind: SocketKind, role: BrowserRole): Promise<Response> {
    const { WebSocketPair } = globalThis as unknown as WorkerdGlobals;
    const { 0: client, 1: server } = new WebSocketPair();
    if (!(await this.#session.join(server, kind, role))) {
      return jsonResponse({ error: "worker replacement rejected" }, 409);
    }
    if (kind === "worker") {
      this.#session.state.wakeAt(wallNow() + KV_REFRESH_S);
    }
    return new Response(null, { status: SWITCHING_PROTOCOLS, webSocket: client } as ResponseInit);
  }
}
