//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A deployment of the Worker's Durable Object, for tests that run without
 * workerd: an identity provider, a registry, and one session's object with the
 * sockets that are connected to it.
 */

import { vi } from "vitest";
import { type DurableObjectContext, SessionRuntime, SqliteStateStore, type WorkerEnv } from "../cloudflare/index.ts";
import { encodeControlFrame } from "../control-channel/index.ts";
import { FakeContext, FakeRegistry, FakeSocket } from "./cf-durable-object.ts";

/** Where the made-up deployment is, and who vouches for its callers. */
export const ORIGIN = "https://uterm.example.test";
const JWKS_URL = "https://idp.example.test/jwks";
const ISSUER = "https://idp.example.test";
const AUDIENCE = "uterm";
/** Long enough to be let through as a secret, and none. */
export const WORKER_TOKEN = "a-worker-bearer-of-more-than-32-characters"; // pragma: allowlist secret

/** What the deployment is configured with. */
export const ENV = {
  AUTH_MODE: "jwt",
  JWT_JWKS_URL: JWKS_URL,
  JWT_ISSUER: ISSUER,
  JWT_AUDIENCE: AUDIENCE,
  WORKER_BEARER_TOKEN: WORKER_TOKEN,
} as const;

const SIGNING = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" } as const;
type KeyPair = Extract<Awaited<ReturnType<typeof crypto.subtle.generateKey>>, { privateKey: unknown }>;

let keys: Promise<{ pair: KeyPair; jwks: unknown }> | undefined;

async function makeKeys(): Promise<{ pair: KeyPair; jwks: unknown }> {
  const pair = (await crypto.subtle.generateKey(
    { ...SIGNING, modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) },
    true,
    ["sign", "verify"],
  )) as KeyPair;
  const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey);
  return { pair, jwks: { keys: [{ ...jwk, kid: "k1", alg: "RS256", use: "sig" }] } };
}

/** The keys that the identity provider shows. */
export async function publicKeys(): Promise<unknown> {
  keys ??= makeKeys();
  return (await keys).jwks;
}

/** A token of the identity provider for one caller. */
export async function tokenFor(
  subject: string,
  roles: string[],
  claims: Record<string, unknown> = {},
): Promise<string> {
  keys ??= makeKeys();
  const { pair } = await keys;
  const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const now = Math.trunc(Date.now() / 1000);
  const payload = { sub: subject, roles, iss: ISSUER, aud: AUDIENCE, iat: now, exp: now + 86_400, ...claims };
  const signed = `${encode({ alg: "RS256", kid: "k1" })}.${encode(payload)}`;
  const signature = await crypto.subtle.sign(SIGNING.name, pair.privateKey, Buffer.from(signed));
  return `${signed}.${Buffer.from(signature).toString("base64url")}`;
}

/** A response that can be the one workerd answers an upgrade with. */
class WorkerdResponse extends Response {
  readonly webSocket: unknown;

  constructor(body?: ConstructorParameters<typeof Response>[0], init?: ResponseInit & { webSocket?: unknown }) {
    const upgrade = init?.status === 101;
    super(body, upgrade ? { ...init, status: 200 } : init);
    if (upgrade) {
      Object.defineProperty(this, "status", { value: 101 });
    }
    this.webSocket = init?.webSocket;
  }
}

/** Put in place what workerd has and Node does not. */
export async function stubWorkerd(): Promise<void> {
  const jwks = await publicKeys();
  vi.stubGlobal("Response", WorkerdResponse);
  vi.stubGlobal(
    "WebSocketPair",
    class {
      readonly 0 = {};
      readonly 1 = new FakeSocket();
    },
  );
  vi.stubGlobal("fetch", async (url: string) => {
    if (String(url) !== JWKS_URL) {
      throw new Error(`nothing is there: ${url}`);
    }
    return Response.json(jwks);
  });
}

/** How a request is made. */
export interface Asked {
  method?: string;
  token?: string;
  headers?: Record<string, string>;
  body?: unknown;
}

/** A request to the deployment. */
export function request(path: string, { method = "GET", token, headers = {}, body }: Asked = {}): Request {
  const sent = new Headers(headers);
  if (token !== undefined) {
    sent.set("Authorization", `Bearer ${token}`);
  }
  if (body !== undefined && !sent.has("Content-Type")) {
    sent.set("Content-Type", "application/json");
  }
  return new Request(`${ORIGIN}${path}`, {
    method,
    headers: sent,
    ...(body === undefined ? {} : { body: typeof body === "string" ? body : JSON.stringify(body) }),
  });
}

/**
 * One session's object, through as many runtimes as it takes.
 *
 * The session is for everybody, unless the test registers it as something else
 * or empties the registry.
 */
export class Deployment {
  readonly kv = new FakeRegistry();
  readonly env: WorkerEnv;
  ctx: FakeContext;
  runtime: SessionRuntime;

  constructor(name: string | null = "s1", settings: Record<string, unknown> = {}) {
    this.env = { ...ENV, SESSION_REGISTRY: this.kv, ...settings };
    this.register({ visibility: "public" });
    this.ctx = new FakeContext(name ?? undefined);
    this.runtime = this.#start();
  }

  #start(): SessionRuntime {
    return new SessionRuntime(this.ctx as DurableObjectContext, this.env);
  }

  /** What the object put away, to look at or to add to. */
  get store(): SqliteStateStore {
    const { sql } = this.ctx.storage;
    return new SqliteStateStore((query, ...bindings) => sql?.exec(query, ...bindings));
  }

  /** Throw the runtime away, and start another over what it left. */
  evict(): FakeSocket[] {
    this.ctx = this.ctx.evict();
    this.runtime = this.#start();
    return this.ctx.sockets;
  }

  /** Say what the registry knows of the session. */
  register(entry: Record<string, unknown>, workerId = "s1"): void {
    this.kv.entries.set(`session:${workerId}`, JSON.stringify({ session_id: workerId, ...entry }));
  }

  /** Ask for something. */
  async ask(path: string, asked: Asked = {}): Promise<Response> {
    const response = await this.runtime.fetch(request(path, asked));
    await this.ctx.settle();
    return response;
  }

  /** Ask for a socket. */
  async upgrade(path: string, asked: Asked = {}): Promise<Response> {
    return await this.ask(path, { ...asked, headers: { Upgrade: "websocket", ...asked.headers } });
  }

  /** Connect, and hand over the object's end. */
  async connect(path: string, asked: Asked = {}): Promise<FakeSocket> {
    const response = await this.upgrade(path, asked);
    if (response.status !== 101) {
      throw new Error(`refused: ${response.status} ${await response.text()}`);
    }
    return this.ctx.sockets.at(-1) as FakeSocket;
  }

  /** Connect the session's worker. */
  async worker(): Promise<FakeSocket> {
    return await this.connect("/ws/worker/s1/term", { token: WORKER_TOKEN });
  }

  /** Connect a browser of somebody with a role. */
  async browser(role = "admin", subject = `${role}-1`): Promise<FakeSocket> {
    return await this.connect("/ws/browser/s1/term", { token: await tokenFor(subject, [role]) });
  }

  /** Have a socket say something. */
  async say(socket: FakeSocket, message: Record<string, unknown> | string | ArrayBuffer): Promise<void> {
    const framed = typeof message === "string" || message instanceof ArrayBuffer;
    await this.runtime.webSocketMessage(socket, framed ? message : encodeControlFrame(message));
    await this.ctx.settle();
  }

  /** Have a socket go. */
  async hangUp(socket: FakeSocket, how: "close" | "error" = "close", code = 1000): Promise<void> {
    socket.readyState = 2;
    await (how === "close" ? this.runtime.webSocketClose(socket, code) : this.runtime.webSocketError(socket));
    await this.ctx.settle();
  }

  /** Have the alarm go off. */
  async ring(): Promise<void> {
    this.ctx.alarmAt = undefined;
    await this.runtime.alarm();
    await this.ctx.settle();
  }
}

/** A session with a worker, and nothing said yet. */
export async function hosted(settings: Record<string, unknown> = {}) {
  const app = new Deployment("s1", settings);
  const worker = await app.worker();
  return { app, worker };
}

/** One of them that an admin has hijacked. */
export async function hijacked(settings: Record<string, unknown> = {}) {
  const { app, worker } = await hosted(settings);
  const admin = await app.browser();
  await app.say(admin, { type: "hijack_request" });
  worker.take();
  const frames = admin.take();
  return { app, worker, admin, frames, token: String(frames[0]?.resume_token) };
}
