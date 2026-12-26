//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A litevirt host, as far as the consoles of its machines go: gRPC over HTTP/2, spoken for real. */

import { once } from "node:events";
import {
  createSecureServer,
  createServer,
  type Http2Server,
  type IncomingHttpHeaders,
  type OutgoingHttpHeaders,
  type ServerHttp2Session,
  type ServerHttp2Stream,
} from "node:http2";
import type { AddressInfo } from "node:net";
import { onTestFinished } from "vitest";

/** One message of gRPC, with whatever is in it. */
export function grpcMessage(content: Uint8Array, flag = 0): Buffer {
  const prefix = Buffer.alloc(5);
  prefix.writeUInt8(flag);
  prefix.writeUInt32BE(content.length, 1);
  return Buffer.concat([prefix, content]);
}

/** `data` in a message of the console's, as long as its length fits in two bytes of seven bits. */
export function consoleSays(data: Uint8Array): Buffer {
  const { length } = data;
  return grpcMessage(Buffer.concat([Buffer.from([0x0a, (length & 0x7f) | 0x80, length >> 7]), data]));
}

/** One call for a console, as the host sees it. */
export class ConsoleCall {
  readonly headers: IncomingHttpHeaders;
  readonly stream: ServerHttp2Stream;
  /** What came with each message, and whether nothing more does. */
  readonly heard: Buffer[] = [];
  hasEnded = false;
  /** What the call was reset with, if it was. */
  resetWith: number | undefined;
  #rest = Buffer.alloc(0);

  constructor(stream: ServerHttp2Stream, headers: IncomingHttpHeaders) {
    this.stream = stream;
    this.headers = headers;
    stream.on("error", () => undefined);
    stream.on("aborted", () => {
      this.resetWith = stream.rstCode;
    });
    stream.on("end", () => {
      this.hasEnded = true;
    });
    stream.on("data", (chunk: Buffer) => {
      this.#rest = Buffer.concat([this.#rest, chunk]);
      while (this.#rest.length >= 5 && this.#rest.length >= 5 + this.#rest.readUInt32BE(1)) {
        const end = 5 + this.#rest.readUInt32BE(1);
        const message = this.#rest.subarray(5, end);
        // The tag, and then a length that says itself how long it is.
        const start = 1 + message.subarray(1).findIndex((byte) => byte < 0x80) + 1;
        this.heard.push(message.subarray(start));
        this.#rest = this.#rest.subarray(end);
      }
    });
  }

  /** Take the call. */
  accept(headers: OutgoingHttpHeaders = {}): this {
    this.stream.respond({ ":status": 200, "content-type": "application/grpc", ...headers }, { waitForTrailers: true });
    return this;
  }

  say(data: Uint8Array): void {
    this.stream.write(consoleSays(data));
  }

  /** End the call with these trailers. */
  end(trailers: OutgoingHttpHeaders = { "grpc-status": "0" }): void {
    this.stream.once("wantTrailers", () => this.stream.sendTrailers(trailers));
    this.stream.end();
  }
}

/** A litevirt host that has `answer` deal with each call, for as long as the test runs. */
export async function litevirtHost(
  answer: (call: ConsoleCall) => void = (call) => call.accept(),
  certificate?: { key: string; cert: string },
): Promise<{ port: number; endpoint: string; calls: ConsoleCall[]; sessions: Set<ServerHttp2Session> }> {
  const calls: ConsoleCall[] = [];
  const sessions = new Set<ServerHttp2Session>();
  const server = (certificate === undefined ? createServer() : createSecureServer(certificate)) as Http2Server;
  server.on("session", (session) => {
    sessions.add(session);
    session.on("error", () => undefined);
    session.on("close", () => sessions.delete(session));
  });
  server.on("sessionError", () => undefined);
  server.on("stream", (stream: ServerHttp2Stream, headers) => {
    const call = new ConsoleCall(stream, headers);
    calls.push(call);
    answer(call);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  onTestFinished(() => {
    for (const session of sessions) {
      session.destroy();
    }
    server.close();
  });
  const { port } = server.address() as AddressInfo;
  return { port, endpoint: `127.0.0.1:${port}`, calls, sessions };
}
