//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Running a {@link ServerApp} on Node's `http`.
 *
 * With `node-socket.ts` the only file in `src/server/` that touches a runtime,
 * and the reason neither is re-exported from the package's default entry: everything else here
 * speaks `Request` and `Response`, which a Worker has too, and a Worker that
 * pulled in `node:http` by importing the server would not start.
 *
 * The port is always the operating system's choice unless a caller names one.
 * A conformance driver binds zero and reports back what it got — nothing in
 * this repository may write a port down, because two of them written down are
 * two of them colliding on somebody's machine.
 */

import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { type Duplex, Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { ReadableStream } from "node:stream/web";
import { SERVER_HOST } from "../defaults/index.ts";
import { carriesPass } from "../sshlogin/index.ts";
import { getLogger } from "../telemetry/index.ts";
import type { ServerApp } from "./app.ts";
import { NodeSockets, type ReadMessage, refuseUpgrade } from "./node-socket.ts";

/** Where a server ended up listening, and how to stop it. */
export interface RunningServer {
  host: string;
  port: number;
  /** The base URL a client should be pointed at. */
  baseUrl: string;
  /** Stop listening and wait until nothing is left open. */
  close(): Promise<void>;
}

/** How to listen. */
export interface ListenOptions {
  /** Which address to bind. Loopback unless a caller insists otherwise. */
  host?: string | undefined;
  /** Which port to bind. Zero — the operating system's choice — by default. */
  port?: number | undefined;
  /** What a conversation is given of a message: control-channel text unless this says otherwise. */
  readMessage?: ReadMessage | undefined;
}

/** What is served: something that answers requests and holds conversations. */
export type ServedApp = Pick<ServerApp, "start" | "handle" | "upgrade">;

/** Longest request body that is read, in bytes. */
export const MAX_BODY_BYTES = 2 * 1024 * 1024;

/** How long a client may go on sending what is not read, in milliseconds. */
export const LINGER_MS = 1000;

/** A request whose body is longer than {@link MAX_BODY_BYTES}. */
export class BodyTooLargeError extends Error {}

/** Turn one of Node's requests into the `Request` the app speaks. */
export async function toRequest(message: IncomingMessage, baseUrl: string, signal?: AbortSignal): Promise<Request> {
  const headers = headersOf(message);
  const method = message.method ?? "GET";
  // A GET or a HEAD may not carry a body, and constructing a `Request` with
  // one throws — so the body is only read for the methods that can have it.
  const init: RequestInit = { method, headers, ...(signal && { signal }) };
  if (method !== "GET" && method !== "HEAD") {
    // One that says it is too long is not waited for.
    if (Number(message.headers["content-length"]) > MAX_BODY_BYTES) {
      throw new BodyTooLargeError("request body too large");
    }
    const chunks: Buffer[] = [];
    let size = 0;
    // Whoever stops here still has an answer to give.
    for await (const chunk of message.iterator({ destroyOnReturn: false }) as AsyncIterable<Buffer>) {
      size += chunk.length;
      if (size > MAX_BODY_BYTES) {
        throw new BodyTooLargeError("request body too large");
      }
      chunks.push(chunk);
    }
    init.body = Buffer.concat(chunks);
  }
  return new Request(new URL(message.url ?? "/", baseUrl), init);
}

function headersOf(message: IncomingMessage): Headers {
  const headers = new Headers();
  // Of two of this name the platform keeps the first. A gateway's pass is good
  // only alone, so what came beside one must not vanish.
  const { authorization = [] } = message.headersDistinct;
  const sent = carriesPass(authorization) ? { ...message.headers, authorization } : message.headers;
  for (const [name, value] of Object.entries(sent)) {
    if (value === undefined) {
      continue;
    }
    // A header sent more than once arrives as a list; each value is added
    // rather than joined, so a receiver reads them as they were sent.
    for (const one of Array.isArray(value) ? value : [value]) {
      headers.append(name, one);
    }
  }
  return headers;
}

/**
 * Write a `Response` back out through Node's stream.
 *
 * One that goes on for as long as there is something to say is written as it
 * comes, as fast as its reader takes it, and ends when its reader does.
 */
export async function writeResponse(response: Response, out: ServerResponse): Promise<void> {
  const headers: Record<string, string | string[]> = {};
  for (const [name, value] of response.headers.entries()) {
    headers[name] = value;
  }
  // The one header that is an entry for each of its values, and cannot be joined.
  const cookies = response.headers.getSetCookie();
  if (cookies.length > 0) {
    headers["set-cookie"] = cookies;
  }
  out.writeHead(response.status, headers);
  if (response.headers.get("content-type")?.startsWith("text/event-stream")) {
    // Sent now: the first thing to say may be a while.
    out.flushHeaders();
    // The headers are out, so there is no other answer left to give than the end.
    await pipeline(Readable.fromWeb(response.body as ReadableStream), out).catch(() => undefined);
    return;
  }
  out.end(Buffer.from(await response.arrayBuffer()));
}

/**
 * Serve an application until it is closed.
 *
 * What it does in the background begins before the socket is bound. Resolves
 * once that is, so a caller can announce the port it was given — which is the
 * whole shape of the conformance protocol's `serve`.
 */
export async function serveApp(app: ServedApp, options: ListenOptions = {}): Promise<RunningServer> {
  const host = options.host ?? SERVER_HOST;
  // An offer of anything but a WebSocket, HTTP/2 say, is answered as if it had not been made.
  const shouldUpgradeCallback = ({ headers }: IncomingMessage) => headers.upgrade?.toLowerCase() === "websocket";
  const server: Server = createServer({ shouldUpgradeCallback }, (message, out) => {
    // The base is only there to make a URL out of a path; the address a
    // caller used is theirs, and nothing here reads it back.
    void handle(app, message, out, `http://${host}`);
  });
  const sockets = new NodeSockets(getLogger("provide.uterm.server.ws"), options.readMessage);
  server.on("upgrade", (message, raw, head) => {
    void upgrade(app, sockets, message, raw, head, `http://${host}`);
  });

  const stop = await app.start();
  return new Promise<RunningServer>((resolve, reject) => {
    // A bind that fails must reject rather than leave the caller waiting for
    // a `listening` that will never come.
    const failed = (error: Error) => void stop().then(() => reject(error));
    server.once("error", failed);
    server.listen(options.port ?? 0, host, () => {
      server.removeListener("error", failed);
      const address = server.address() as AddressInfo;
      resolve({
        host: address.address,
        port: address.port,
        baseUrl: `http://${host}:${address.port}`,
        close: async () => {
          const closed = new Promise<void>((done) => {
            server.close(() => done());
          });
          await sockets.close();
          await stop();
          // Connections a client left open would otherwise hold the process up
          // long past the harness's patience.
          server.closeAllConnections();
          await closed;
        },
      });
    });
  });
}

/**
 * Answer a request whose body is too long, and close its connection.
 *
 * Cutting it off at once would lose the answer for a client that is still
 * sending. So what it sends goes nowhere, for as long as {@link LINGER_MS}.
 */
async function refuseBody(message: IncomingMessage, out: ServerResponse, said: string): Promise<void> {
  const headers = {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(said),
    connection: "close",
  };
  out.writeHead(413, headers);
  out.write(said);
  await new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, LINGER_MS);
    message.once("close", () => {
      clearTimeout(timer);
      resolve();
    });
    message.resume();
  });
  out.end();
  message.destroy();
}

/** One request, answered — or refused with a 500 nobody has to guess at. */
async function handle(app: ServedApp, message: IncomingMessage, out: ServerResponse, base: string): Promise<void> {
  try {
    // The socket's own address, not `X-Forwarded-For`: what the rate limit is
    // keyed on has to be something the caller cannot choose for itself.
    // One that hangs up is known to whoever still waits on its behalf.
    const gone = new AbortController();
    out.once("close", () => gone.abort());
    const request = await toRequest(message, base, gone.signal);
    await writeResponse(await app.handle(request, message.socket.remoteAddress), out);
  } catch (error) {
    if (error instanceof BodyTooLargeError) {
      await refuseBody(message, out, JSON.stringify({ detail: error.message }));
      return;
    }
    // A handler that threw is this server's fault, and the connection must
    // still be answered: a client left hanging cannot tell a crash from a
    // slow response.
    out.writeHead(500, { "content-type": "application/json" });
    out.end(JSON.stringify({ detail: "Internal Server Error" }));
  }
}

/** One upgrade: the conversation it asks for, or the refusal. */
async function upgrade(
  app: ServedApp,
  sockets: NodeSockets,
  message: IncomingMessage,
  raw: Duplex,
  head: Buffer,
  base: string,
): Promise<void> {
  // A client that is gone before it was answered must not end the process.
  raw.on("error", () => raw.destroy());
  try {
    const opened = await app.upgrade(
      new Request(new URL(message.url as string, base), { headers: headersOf(message) }),
      message.socket.remoteAddress,
    );
    if (opened instanceof Response) {
      await refuseUpgrade(opened, raw);
    } else {
      sockets.accept(message, raw, head, opened);
    }
  } catch {
    await refuseUpgrade(Response.json({ detail: "Internal Server Error" }, { status: 500 }), raw);
  }
}
