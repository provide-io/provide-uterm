//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What an SSH gateway asks of the server, each time with a new pass.
 *
 * The design is `docs/decisions/ard-ssh-gateway-login.md`. No proxy of the environment is
 * used and no redirect is followed: a pass goes to the configured server alone.
 *
 * Port of `provide.uterm.gateway.server_client`.
 */

import { type KeyObject, X509Certificate } from "node:crypto";
import { on } from "node:events";
import { readFileSync } from "node:fs";
import * as http from "node:http";
import * as https from "node:https";
import { WebSocket } from "ws";
import { parseJson } from "../control-channel/index.ts";
import { isGatewayId } from "../serverconfig/gateways.ts";
import { isSafeOrigin, KEYS_PAGE, makePass, type PassDoor, passAudience } from "../sshlogin/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger } from "../telemetry/index.ts";
import { keepAlive } from "../transports/keep-alive.ts";

/** How long the server has to answer. */
export const ANSWER_TIMEOUT_MS = 10_000;
/** How much it may say. */
export const MAX_ANSWER_BYTES = 4 * 1024 * 1024;
export const MAX_FRAME_BYTES = 16 * 1024 * 1024;

/** Messages that wait for the visitor before the server has to. */
const MAX_WAITING_MESSAGES = 16;
/** How long the server may take over its goodbye. */
const CLOSE_TIMEOUT_MS = 1000;
const NORMAL_CLOSURE = 1000;
const SWITCHING_PROTOCOLS = 101;
const NOT_FOUND = 404;

/** The server could not be asked, or what it said is no answer. */
export class NoAnswerError extends Error {
  override name = "NoAnswerError";
}

/** The server knows no such doors: a Worker at the edge, or nothing of ours. */
export class NoSshLoginError extends NoAnswerError {
  override name = "NoSshLoginError";
}

/** The server does not let this person in, or no longer. */
export class NotLetInError extends Error {
  override name = "NotLetInError";
}

/** The session is not for this person. */
export class NotOpenedError extends Error {
  override name = "NotOpenedError";
}

/** What the server says of whoever asks for a terminal, by the status that it answers with. */
const REFUSALS: ReadonlyMap<number | undefined, new () => Error> = new Map([
  [401, NotLetInError],
  [403, NotOpenedError],
]);

/** Somebody at the gateway: the key they hold, and where they are. */
export interface Visitor {
  fingerprint: string;
  address: string;
}

/** A session that somebody may open. */
export interface OpenableSession {
  sessionId: string;
  displayName: string;
}

/** Whom a key stands for, as the server says. */
export interface Person {
  subject: string;
  role: string;
  sessions: readonly OpenableSession[];
}

/** How a terminal socket ended. */
export interface SocketEnd {
  code: number;
  reason: string;
}

/** The terminal socket of one session. */
export interface TerminalSocket {
  /** What the server says, until it says no more. */
  messages: AsyncIterable<string>;
  /** Resolves once it is sent, and rejects if the socket has ended. */
  send(text: string): Promise<void>;
  /** Resolves when it has ended. */
  ended: Promise<SocketEnd>;
  close(): Promise<void>;
}

const logger = () => getLogger("provide.uterm.gateway");

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** The person that `answer` tells of, or nothing if it has not the form it should have. */
function personOf({ subject, role, sessions }: Record<string, unknown>): Person | undefined {
  if (typeof subject !== "string" || typeof role !== "string" || !Array.isArray(sessions)) {
    return undefined;
  }
  const found: OpenableSession[] = [];
  for (const row of sessions as unknown[]) {
    const { session_id: sessionId, display_name: displayName } = isRecord(row) ? row : {};
    if (typeof sessionId !== "string" || typeof displayName !== "string") {
      return undefined;
    }
    found.push({ sessionId, displayName });
  }
  return { subject, role, sessions: found };
}

/** What asks one server and nobody else. */
export type ServerAgent = http.Agent | https.Agent;

/**
 * An agent for `origin`, whose certificate is checked against `caFile` alone if there is one.
 *
 * An agent of one's own takes no proxy from the environment.
 *
 * @throws {Error} If the file cannot be read or holds no certificate.
 */
export function agentFor(origin: string, caFile?: string): ServerAgent {
  const ca = caFile === undefined ? undefined : readFileSync(caFile, "utf8");
  if (ca !== undefined) {
    try {
      // Node ignores an authority that it cannot read.
      new X509Certificate(ca);
    } catch {
      throw new Error(`${caFile} holds no certificate`);
    }
  }
  // Said out loud, since the environment can lower the default.
  return origin.startsWith("https:")
    ? new https.Agent({ rejectUnauthorized: true, ...(ca !== undefined && { ca }) })
    : new http.Agent();
}

/** The JSON that `chunks` hold. */
function jsonIn(chunks: readonly Buffer[]): unknown {
  return parseJson(new TextDecoder("utf-8", { fatal: true }).decode(Buffer.concat(chunks)));
}

/** The same, or nothing if it is no JSON. */
function jsonOrNothing(chunks: readonly Buffer[]): unknown {
  try {
    return jsonIn(chunks);
  } catch {
    return undefined;
  }
}

/** One question. */
export interface Question {
  method: string;
  url: string;
  authorization: string;
  /** What is sent with it, as JSON. */
  json?: unknown;
}

/**
 * The status and the JSON of an answer. What is not found need not say so in JSON.
 *
 * @throws {NoAnswerError} If there is none.
 */
export async function ask(
  agent: ServerAgent,
  { method, url, authorization, json }: Question,
  timeoutMs = ANSWER_TIMEOUT_MS,
): Promise<{ status: number; body: unknown }> {
  const body = json === undefined ? undefined : JSON.stringify(json);
  const headers = {
    Authorization: authorization,
    // What is compressed could be short and still fill the memory.
    "Accept-Encoding": "identity",
    ...(body !== undefined && { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) }),
  };
  try {
    const { request } = url.startsWith("https:") ? https : http;
    const answer = await new Promise<http.IncomingMessage>((resolve, reject) => {
      const sent = request(url, { method, agent, headers, signal: AbortSignal.timeout(timeoutMs) }, resolve);
      sent.on("error", reject);
      sent.end(body);
    });
    if ((answer.headers["content-encoding"] ?? "identity") !== "identity") {
      answer.destroy();
      throw new Error("compressed");
    }
    const chunks: Buffer[] = [];
    let size = 0;
    for await (const chunk of answer as AsyncIterable<Buffer>) {
      size += chunk.length;
      if (size > MAX_ANSWER_BYTES) {
        throw new Error("too long");
      }
      chunks.push(chunk);
    }
    const status = answer.statusCode as number;
    if (status === NOT_FOUND) {
      return { status, body: jsonOrNothing(chunks) };
    }
    return { status, body: jsonIn(chunks) };
  } catch (error) {
    // Not the message, which may quote what was said.
    logger().warn({ error: diagnosticCode(error) }, "gateway_no_answer");
    throw new NoAnswerError();
  }
}

/** Whom a client speaks for, and to whom. */
export interface ServerClientOptions {
  url: string;
  /** The id of the gateway in the server's configuration. */
  gatewayId: string;
  key: KeyObject;
  /** The authority of the server's certificate, if it is a private one. */
  caFile?: string | undefined;
  /** Seconds since the epoch. */
  now?: () => number;
  answerTimeoutMs?: number;
  maxFrameBytes?: number;
}

/** The server, asked in the name of one gateway. */
export class ServerClient {
  /** The address of the server, without a slash at its end. */
  readonly url: string;
  readonly #audience: string;
  readonly #agent: ServerAgent;
  readonly #options: ServerClientOptions;

  /** @throws {Error} If a pass may not go to such an address, or no server knows such an id. */
  constructor(options: ServerClientOptions) {
    if (!isGatewayId(options.gatewayId)) {
      throw new Error("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -");
    }
    this.#audience = passAudience(options.url);
    if (!isSafeOrigin(this.#audience)) {
      throw new Error("the server's address must be https, unless its host is loopback");
    }
    this.#options = options;
    this.url = this.#audience + new URL(options.url).pathname.replace(/(?<!\/)\/+$/, "");
    this.#agent = agentFor(this.#audience, options.caFile);
  }

  /** Where a person registers a key. */
  get keysPage(): string {
    return `${this.url}${KEYS_PAGE}`;
  }

  #pass(door: PassDoor, visitor: Visitor, sessionId?: string): string {
    const { gatewayId, key, now = () => Date.now() / 1000 } = this.#options;
    return makePass(key, {
      gateway: gatewayId,
      audience: this.#audience,
      door,
      fingerprint: visitor.fingerprint,
      address: visitor.address,
      now: now(),
      ...(sessionId !== undefined && { sessionId }),
    });
  }

  async #ask(method: string, path: string, authorization: string) {
    const question = { method, url: this.url + path, authorization };
    const { status, body } = await ask(this.#agent, question, this.#options.answerTimeoutMs);
    if (status === NOT_FOUND) {
      logger().warn({}, "gateway_no_ssh_login");
      throw new NoSshLoginError();
    }
    return { status, body: isRecord(body) ? body : {} };
  }

  /**
   * Whether the key opens anything.
   *
   * @throws {NoSshLoginError} If the server has no such door.
   * @throws {NoAnswerError} If the server does not say.
   */
  async isKnown(visitor: Visitor): Promise<boolean> {
    const { status, body } = await this.#ask("POST", "/api/gateway/key", this.#pass("key", visitor));
    if (status !== 200 || typeof body.known !== "boolean") {
      // A 401 here is about this gateway, not about the key.
      logger().warn({ status }, "gateway_key_not_checked");
      throw new NoAnswerError();
    }
    return body.known;
  }

  /**
   * Who the holder of the key is, and what they may open.
   *
   * @throws {NotLetInError} If the server lets them in no more.
   * @throws {NoSshLoginError} If the server has no such door.
   * @throws {NoAnswerError} If it does not say.
   */
  async person(visitor: Visitor): Promise<Person> {
    const { status, body } = await this.#ask("GET", "/api/gateway/sessions", this.#pass("sessions", visitor));
    if (status === 401) {
      throw new NotLetInError();
    }
    const person = status === 200 ? personOf(body) : undefined;
    if (person === undefined) {
      logger().warn({ status }, "gateway_sessions_not_told");
      throw new NoAnswerError();
    }
    return person;
  }

  /**
   * The terminal socket of a session, opened for the holder of the key.
   *
   * @throws {NotLetInError} If the server does not let them in.
   * @throws {NotOpenedError} If the session is not for them.
   * @throws {NoAnswerError} If there is no socket for any other reason.
   */
  async terminal(visitor: Visitor, sessionId: string): Promise<TerminalSocket> {
    const url = `ws${this.url.slice("http".length)}/ws/browser/${sessionId}/term`;
    const ws = new WebSocket(url, {
      agent: this.#agent,
      headers: { Authorization: this.#pass("open", visitor, sessionId) },
      handshakeTimeout: this.#options.answerTimeoutMs ?? ANSWER_TIMEOUT_MS,
      maxPayload: this.#options.maxFrameBytes ?? MAX_FRAME_BYTES,
      perMessageDeflate: false,
      followRedirects: false,
    });
    const ended = new Promise<SocketEnd>((resolve) => {
      ws.once("close", (code, reason) => resolve({ code, reason: reason.toString("utf8") }));
    });
    // Listened to from here on, so that nothing is missed that comes with the answer.
    const messages = on(ws, "message", {
      close: ["close"],
      highWaterMark: MAX_WAITING_MESSAGES,
      lowWaterMark: 1,
    }) as AsyncIterableIterator<[Buffer]>;
    const answer = await new Promise<{ status: number | undefined } | NodeJS.ErrnoException>((resolve) => {
      ws.once("open", () => resolve({ status: SWITCHING_PROTOCOLS }));
      ws.once("unexpected-response", (request, { statusCode }) => {
        resolve({ status: statusCode });
        request.destroy();
      });
      // Once the socket is open this is followed by its end, which is what is waited for.
      ws.on("error", resolve);
    });
    if (answer instanceof Error) {
      logger().warn({ error: diagnosticCode(answer) }, "gateway_no_terminal");
      throw new NoAnswerError();
    }
    if (answer.status !== SWITCHING_PROTOCOLS) {
      logger().warn({ status: answer.status }, "gateway_terminal_refused");
      throw new (REFUSALS.get(answer.status) ?? NoAnswerError)();
    }
    keepAlive(ws);
    return {
      messages: textOf(messages),
      ended,
      send: (text) =>
        new Promise((resolve, reject) => {
          ws.send(text, (error) => (error ? reject(error) : resolve()));
        }),
      async close() {
        // Its answer to the close is behind what nobody reads any more.
        ws.resume();
        ws.close(NORMAL_CLOSURE);
        const late = setTimeout(() => ws.terminate(), CLOSE_TIMEOUT_MS);
        await ended;
        clearTimeout(late);
      },
    };
  }
}

/** What `messages` say. An error of the socket is one way for them to end. */
async function* textOf(messages: AsyncIterable<[Buffer]>): AsyncGenerator<string> {
  try {
    for await (const [data] of messages) {
      yield data.toString("utf8");
    }
  } catch {
    // How it ended is told by the socket.
  }
}
