//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A reverse proxy whose traffic is seen through a tunnel, and can be held there.
 *
 * Port of `_run_inspect` in the Python module `provide.uterm.cli.inspect`. The
 * target is a port of this machine. What it answers goes back to the client as
 * it came, encoding included; what is shown of it is decoded.
 */

import {
  type ClientRequest,
  createServer,
  type IncomingMessage,
  type OutgoingHttpHeaders,
  request as requestTarget,
  type Server,
  type ServerResponse,
} from "node:http";
import { promisify } from "node:util";
import { brotliDecompress, gunzip, inflate, inflateRaw, zstdDecompress } from "node:zlib";
import { parseJson } from "../control-channel/index.ts";
import { LOOPBACK } from "../defaults/index.ts";
import { pyRoundTo } from "../pycompat/rounding.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger } from "../telemetry/index.ts";
import { CHANNEL_DATA, CHANNEL_HTTP, encodeControl, encodeFrame } from "../tunnel/index.ts";
import type { TunnelSocket } from "./client.ts";
import { encodeBody, formatLogLine, forwardedRequestHeaders, requestPath } from "./http-proxy.ts";
import { type InterceptDecision, type InterceptGate, parseActionMessage } from "./intercept.ts";
import { frameOf } from "./node-socket.ts";

export interface InspectLimits {
  /** The longest body of a request or an answer. */
  maxBodyBytes: number;
  maxConnections: number;
  /** How long the head of a request may take, and all of it, in milliseconds. */
  headersTimeoutMs: number;
  requestTimeoutMs: number;
  /** How long the target may say nothing. */
  targetTimeoutMs: number;
}

export const DEFAULT_INSPECT_LIMITS: Readonly<InspectLimits> = {
  maxBodyBytes: 64 << 20,
  maxConnections: 256,
  headersTimeoutMs: 30_000,
  requestTimeoutMs: 60_000,
  targetTimeoutMs: 5000,
};

/** Headers about one connection, which end with it (RFC 9110, section 7.6.1), and the credentials for a proxy. */
const HOP_BY_HOP: readonly string[] = [
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "proxy-connection",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
];

/** The most encodings that are undone on one body. */
const MAX_ENCODINGS = 4;

type Decoder = (body: Uint8Array, limits: { maxOutputLength: number }) => Promise<Uint8Array>;

const DECODERS: ReadonlyMap<string, Decoder> = new Map<string, Decoder>([
  ["gzip", promisify(gunzip)],
  ["x-gzip", promisify(gunzip)],
  ["br", promisify(brotliDecompress)],
  ["zstd", promisify(zstdDecompress)],
  // Meant to be zlib, and sent bare by enough servers.
  ["deflate", (body, limits) => promisify(inflate)(body, limits).catch(() => promisify(inflateRaw)(body, limits))],
]);

/** The lines of a head, as pairs with their names in lower case. */
function linesOf({ rawHeaders }: IncomingMessage): [string, string][] {
  return rawHeaders.flatMap((name, index) =>
    index % 2 === 0 ? [[name.toLowerCase(), rawHeaders[index + 1] as string] as [string, string]] : [],
  );
}

/** `lines` without those that are about this connection alone. */
function passedOn(lines: readonly [string, string][]): [string, string][] {
  const named = lines.filter(([name]) => name === "connection").flatMap(([, value]) => value.toLowerCase().split(","));
  const dropped = new Set([...HOP_BY_HOP, ...named.map((name) => name.trim())]);
  return lines.filter(([name]) => !dropped.has(name));
}

/** A body that is longer than it may be. */
class TooLong extends Error {}

async function bodyOf(message: IncomingMessage, most: number): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of message as AsyncIterable<Buffer>) {
    size += chunk.length;
    if (size > most) {
      throw new TooLong("the body is too large");
    }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

/** `body` as somebody can read it; as it is, when it is not what `encoding` says. */
async function decoded(body: Buffer, encoding: string, most: number): Promise<Uint8Array> {
  const names = encoding
    .toLowerCase()
    .split(",")
    .map((name) => name.trim())
    .filter((name) => name !== "" && name !== "identity");
  const decoders = names.map((name) => DECODERS.get(name));
  if (body.length === 0 || names.length > MAX_ENCODINGS) {
    return body;
  }
  try {
    let plain: Uint8Array = body;
    // The last one named was the last applied.
    for (const decode of decoders.reverse()) {
      if (decode === undefined) {
        return body;
      }
      plain = await decode(plain, { maxOutputLength: most });
    }
    return plain;
  } catch {
    return body;
  }
}

/** Answer in the proxy's own words. */
function plain(response: ServerResponse, status: number, text: string): void {
  response.writeHead(status, { "content-type": "text/plain", "content-length": Buffer.byteLength(text) }).end(text);
}

/** A request on its way to the target. */
interface Forwarded {
  id: string;
  method: string;
  /** Its path, and that with its query. */
  path: string;
  target: string;
  headers: OutgoingHttpHeaders;
  body: Uint8Array;
}

/** What one run of `uterm-ts inspect` is. */
export class InspectProxy {
  readonly #tunnel: TunnelSocket;
  readonly #gate: InterceptGate;
  readonly #port: number;
  readonly #say: (line: string) => void;
  readonly #limits: InspectLimits;
  #requests = 0;

  /** @param say Where a line for each request and each answer goes, besides the tunnel. */
  constructor(
    tunnel: TunnelSocket,
    gate: InterceptGate,
    port: number,
    say: (line: string) => void,
    limits: Partial<InspectLimits> = {},
  ) {
    this.#tunnel = tunnel;
    this.#gate = gate;
    this.#port = port;
    this.#say = say;
    this.#limits = { ...DEFAULT_INSPECT_LIMITS, ...limits };
  }

  /** The server that clients talk to. It listens nowhere yet. */
  server(): Server {
    const { headersTimeoutMs, requestTimeoutMs, maxConnections } = this.#limits;
    const server = createServer({ headersTimeout: headersTimeoutMs, requestTimeout: requestTimeoutMs });
    server.maxConnections = maxConnections;
    server.on("request", (request: IncomingMessage, response: ServerResponse) => {
      this.#handle(request, response).catch((error: Error) => {
        // The client left, or its body is not to be had.
        getLogger("provide.uterm.cli").debug({ error: diagnosticCode(error) }, "inspect_request_failed");
        response.destroy();
      });
    });
    return server;
  }

  /** Say what this is, and how requests are treated. */
  async open(): Promise<void> {
    await this.#tunnel.send(
      encodeControl({ type: "open", channel: CHANNEL_HTTP, tunnel_type: "http", local_port: this.#port }),
    );
    await this.#tellState();
  }

  /** Do what viewers ask for, until the tunnel ends. Then nobody decides any more, and nothing is held. */
  async receive(): Promise<void> {
    try {
      for (;;) {
        const message = await this.#tunnel.recv();
        const action = actionOf(message);
        if (action !== undefined) {
          await this.#act(action);
        }
      }
    } catch {
      this.#gate.enabled = false;
      this.#gate.cancelAll("forward");
    }
  }

  async #act(action: InspectCommand): Promise<void> {
    const gate = this.#gate;
    if (action.type === "http_action") {
      const logger = getLogger("provide.uterm.cli");
      const { id } = action;
      const decision = parseActionMessage(action, {
        headersDenied: (names) => logger.warn({ names }, "intercept_headers_denied"),
        invalidBody: () => logger.warn({}, "intercept_invalid_body"),
      });
      if (!gate.resolve(id, decision)) {
        logger.warn({}, "intercept_unknown_id");
      }
      return;
    }
    if (action.type === "http_intercept_toggle") {
      gate.enabled = action.enabled;
    } else {
      gate.inspectEnabled = action.enabled;
      gate.enabled &&= gate.inspectEnabled;
    }
    if (!gate.enabled) {
      gate.cancelAll("forward");
    }
    await this.#tellState();
  }

  async #tellState(): Promise<void> {
    const { enabled, inspectEnabled, timeoutS, timeoutAction } = this.#gate;
    await this.#tell({
      type: "http_intercept_state",
      enabled,
      inspect_enabled: inspectEnabled,
      timeout_s: timeoutS,
      timeout_action: timeoutAction,
    });
  }

  /** Show viewers `event`. Without a tunnel there are none, and the traffic goes on. */
  async #tell(event: Record<string, unknown>): Promise<void> {
    await this.#tunnel.send(encodeFrame(CHANNEL_HTTP, Buffer.from(JSON.stringify(event)))).catch(() => undefined);
  }

  async #log(line: string): Promise<void> {
    this.#say(line);
    await this.#tunnel.send(encodeFrame(CHANNEL_DATA, Buffer.from(`${line}\n`))).catch(() => undefined);
  }

  async #handle(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const url = request.url as string;
    if (!url.startsWith("/")) {
      plain(response, 400, "Unsupported request");
      return;
    }
    let body: Buffer;
    try {
      body = await bodyOf(request, this.#limits.maxBodyBytes);
    } catch (error) {
      if (error instanceof TooLong) {
        response.setHeader("connection", "close");
        plain(response, 413, "Request body refused");
        return;
      }
      throw error;
    }
    const [raw, query] = [url.split("?", 1)[0] as string, url.includes("?") ? url.slice(url.indexOf("?")) : ""];
    const path = requestPath("", Buffer.from(raw, "latin1"));
    const target = query === "?" ? path : `${path}${query}`;
    const method = request.method as string;
    this.#requests += 1;
    const id = `r${this.#requests}`;
    const lines = linesOf(request);
    const headers = Object.fromEntries(lines);

    // Waited for before it is told of, so that no answer comes too early.
    const held = this.#gate.enabled && this.#gate.inspectEnabled ? this.#held(id) : undefined;
    if (this.#gate.inspectEnabled) {
      await this.#tell({
        type: "http_req",
        id,
        ts: Date.now() / 1000,
        method,
        url: target,
        headers,
        intercepted: held !== undefined,
        ...encodeBody(body, headers["content-type"] ?? ""),
      });
      await this.#log(formatLogLine(method, path, undefined, undefined, body.length));
    }
    const forwarded: Forwarded = {
      id,
      method,
      path,
      target,
      headers: forwardedRequestHeaders(Object.fromEntries(passedOn(lines))),
      body,
    };
    const decision = await held;
    if (decision?.action === "drop") {
      plain(response, 502, "Request dropped by interceptor");
      await this.#tell({
        type: "http_res",
        id,
        ts: Date.now() / 1000,
        status: 502,
        status_text: "Dropped",
        headers: {},
        body_size: 0,
        duration_ms: 0,
      });
      return;
    }
    await this.#forward(
      { ...forwarded, headers: decision?.headers ?? forwarded.headers, body: decision?.body ?? body },
      response,
    );
  }

  /** The decision on request `id`, whose wait ends with it. */
  async #held(id: string): Promise<InterceptDecision> {
    let timer: NodeJS.Timeout | undefined;
    const decision = await this.#gate.awaitDecision(
      id,
      (seconds) =>
        new Promise((resolve) => {
          timer = setTimeout(resolve, seconds * 1000);
        }),
    );
    clearTimeout(timer);
    return decision;
  }

  async #forward(request: Forwarded, response: ServerResponse): Promise<void> {
    const start = performance.now();
    let answer: IncomingMessage;
    let body: Buffer;
    try {
      answer = await this.#ask(request);
      body = await bodyOf(answer, this.#limits.maxBodyBytes);
    } catch (error) {
      plain(response, 502, `Bad Gateway: ${(error as Error).message}`);
      return;
    }
    const took = performance.now() - start;
    const status = answer.statusCode as number;
    const statusText = answer.statusMessage as string;
    const lines = linesOf(answer);
    if (this.#gate.inspectEnabled) {
      const headers: Record<string, string> = {};
      for (const [name, value] of lines) {
        headers[name] = name in headers ? `${headers[name]}, ${value}` : value;
      }
      const shown = await decoded(body, headers["content-encoding"] ?? "", this.#limits.maxBodyBytes);
      await this.#tell({
        type: "http_res",
        id: request.id,
        ts: Date.now() / 1000,
        status,
        status_text: statusText,
        headers,
        duration_ms: pyRoundTo(took, 1),
        ...encodeBody(shown, headers["content-type"] ?? ""),
      });
      await this.#log(formatLogLine(request.method, request.path, status, took, shown.length));
    }
    const back = passedOn(lines);
    // An answer to HEAD, or 304, states the length of a body that it does not have.
    if (body.length > 0 && !back.some(([name]) => name === "content-length")) {
      back.push(["content-length", String(body.length)]);
    }
    response.writeHead(status, statusText, back.flat()).end(body);
  }

  /** Ask the target, which has so long to say each thing. */
  #ask({ method, target, headers, body }: Forwarded): Promise<IncomingMessage> {
    return new Promise((resolve, reject) => {
      const asked: ClientRequest = requestTarget({
        host: LOOPBACK,
        port: this.#port,
        method,
        path: target,
        headers: body.length > 0 ? { ...headers, "content-length": body.length } : headers,
        timeout: this.#limits.targetTimeoutMs,
      });
      asked.on("timeout", () => asked.destroy(new Error("the target took too long")));
      asked.on("response", resolve);
      asked.on("error", reject);
      asked.end(body);
    });
  }
}

type InspectCommand =
  | { type: "http_intercept_toggle" | "http_inspect_toggle"; enabled: boolean }
  | { type: "http_action"; id: string; action: "forward" | "drop" | "modify" };

function isCommand(value: unknown): value is InspectCommand {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const { type, id, action, enabled, headers, body_b64: body } = value as Record<string, unknown>;
  if (type === "http_intercept_toggle" || type === "http_inspect_toggle") return typeof enabled === "boolean";
  if (type !== "http_action" || typeof id !== "string" || id.length === 0) return false;
  if (action === "forward" || action === "drop") return true;
  if (action !== "modify") return false;
  if (headers !== undefined) {
    if (typeof headers !== "object" || headers === null || Array.isArray(headers)) return false;
    if (!Object.values(headers).every((item) => typeof item === "string")) return false;
  }
  return body === undefined || (typeof body === "string" && Buffer.from(body, "base64").toString("base64") === body);
}

/** What a viewer asks for with `message`, or nothing. */
export function actionOf(message: Uint8Array | string): InspectCommand | undefined {
  const frame = typeof message === "string" ? undefined : frameOf(message);
  const text = typeof message === "string" ? message : frame?.channel === CHANNEL_HTTP ? frame.payload : undefined;
  if (text === undefined) {
    return undefined;
  }
  try {
    const action = parseJson(typeof text === "string" ? text : new TextDecoder("utf-8", { fatal: true }).decode(text));
    return isCommand(action) ? action : undefined;
  } catch {
    return undefined;
  }
}
