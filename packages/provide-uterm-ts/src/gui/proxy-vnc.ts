//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The console of a machine on a litevirt host, as a stream of bytes.
 *
 * Its host has no port for it. What it has is `litevirt.v1.LiteVirt/ProxyVNC`,
 * a gRPC call that carries RFB both ways, one piece to a message: the slice of
 * `litevirt/v1/vnc.proto` that is held with the Go port. A client of one call
 * with one field needs no gRPC library, only HTTP/2.
 */

import {
  type ClientHttp2Session,
  type ClientHttp2Stream,
  connect,
  constants,
  type IncomingHttpHeaders,
} from "node:http2";
import { Duplex } from "node:stream";

/** The protocol a TLS connection has to agree on. */
export const HTTP2_PROTOCOL = "h2";

const PROXY_VNC = "/litevirt.v1.LiteVirt/ProxyVNC";
/** The metadata that names the machine, and what may be in it. */
const VM_NAME = "x-vm-name";
const SAYABLE = /^[\x20-\x7e]*$/;

/** The largest message there may be, which is what gRPC takes unless it is told otherwise. */
export const MAX_MESSAGE = 4 * 1024 * 1024;
/** The flag of a compressed message, and its length. */
const PREFIX_SIZE = 5;
/** How much may be on its way before it is acknowledged: a picture is large. */
const WINDOW = 2 * 1024 * 1024;

/** The status of a call that went well. */
const OK = "0";
/** The most of a peer's own words that is repeated. */
const MAX_REASON = 200;

/** The tag of `VNCData.data`: the first field, with a length in front of it. */
const DATA_TAG = 0x0a;

function varint(value: number): number[] {
  const bytes: number[] = [];
  let rest = value;
  for (; rest > 0x7f; rest >>>= 7) {
    bytes.push((rest & 0x7f) | 0x80);
  }
  return [...bytes, rest];
}

/** `data` as the one message that carries it. */
export function encodeVncData(data: Uint8Array): Buffer {
  const field = [DATA_TAG, ...varint(data.length)];
  const prefix = Buffer.alloc(PREFIX_SIZE);
  prefix.writeUInt32BE(field.length + data.length, 1);
  return Buffer.concat([prefix, Buffer.from(field), data]);
}

/** Reads a message field by field. */
class Fields {
  readonly #message: Buffer;
  #at = 0;

  constructor(message: Buffer) {
    this.#message = message;
  }

  get done(): boolean {
    return this.#at === this.#message.length;
  }

  take(count: number): Buffer {
    const taken = this.#message.subarray(this.#at, this.#at + count);
    if (taken.length !== count) {
      throw new Error("litevirt sent a message that is cut off");
    }
    this.#at += count;
    return taken;
  }

  /** A number, of which only the lower 32 bits are of interest here. */
  number(): number {
    let value = 0;
    for (let shift = 0; shift < 70; shift += 7) {
      const byte = this.take(1)[0] as number;
      value |= shift < 32 ? (byte & 0x7f) << shift : 0;
      if (byte < 0x80) {
        return value >>> 0;
      }
    }
    throw new Error("litevirt sent a number that does not end");
  }
}

/** What a message carries. A field that came with a later version is passed over. */
export function decodeVncData(message: Buffer): Buffer {
  const fields = new Fields(message);
  let data: Buffer = Buffer.alloc(0);
  while (!fields.done) {
    const tag = fields.number();
    switch (tag & 7) {
      case 0:
        fields.number();
        break;
      case 1:
        fields.take(8);
        break;
      case 2: {
        const bytes = fields.take(fields.number());
        data = tag === DATA_TAG ? bytes : data;
        break;
      }
      case 5:
        fields.take(4);
        break;
      default:
        throw new Error("litevirt sent a message that is none of its own");
    }
  }
  return data;
}

/** Puts messages together out of what arrives. */
class Messages {
  #parts: Buffer[] = [];
  #arrived = 0;
  /** What has to be there for the next step, and whether it is the message itself. */
  #wanted = PREFIX_SIZE;
  #inMessage = false;

  /** Whether the call may end here. */
  get complete(): boolean {
    return this.#arrived === 0 && !this.#inMessage;
  }

  *feed(chunk: Buffer): Generator<Buffer> {
    this.#parts.push(chunk);
    this.#arrived += chunk.length;
    if (this.#arrived < this.#wanted) {
      return;
    }
    let rest = Buffer.concat(this.#parts);
    while (rest.length >= this.#wanted) {
      const taken = rest.subarray(0, this.#wanted);
      rest = rest.subarray(this.#wanted);
      this.#inMessage = !this.#inMessage;
      if (this.#inMessage) {
        this.#wanted = this.#sizeIn(taken);
      } else {
        this.#wanted = PREFIX_SIZE;
        yield taken;
      }
    }
    this.#parts = [rest];
    this.#arrived = rest.length;
  }

  #sizeIn(prefix: Buffer): number {
    if (prefix[0] !== 0) {
      throw new Error("litevirt sent a compressed message, which nobody asked for");
    }
    const size = prefix.readUInt32BE(1);
    if (size > MAX_MESSAGE) {
      throw new Error(`litevirt sent a message of ${size} bytes`);
    }
    return size;
  }
}

/** What the end of a call says that went wrong, or nothing. */
function failureIn(headers: IncomingHttpHeaders): Error | undefined {
  const status = headers["grpc-status"];
  if (status === OK) {
    return undefined;
  }
  if (status === undefined) {
    return new Error("litevirt ended the call without a word");
  }
  let reason = String(headers["grpc-message"] ?? "");
  try {
    reason = decodeURIComponent(reason);
  } catch {
    // As it is, then.
  }
  return new Error(`litevirt ended the call with status ${status}: ${reason.slice(0, MAX_REASON)}`);
}

/** An open call. What is written at once is one message, and so never cut in two by another. */
class ProxyVnc extends Duplex {
  readonly #session: ClientHttp2Session;
  readonly #stream: ClientHttp2Stream;

  constructor(session: ClientHttp2Session, stream: ClientHttp2Stream) {
    // Once the host has ended the call there is nobody left to write to.
    super({ allowHalfOpen: false });
    this.#session = session;
    this.#stream = stream;
    const messages = new Messages();
    let end: IncomingHttpHeaders = {};
    stream.on("trailers", (trailers) => {
      end = trailers;
    });
    stream.on("data", (chunk: Buffer) => {
      try {
        for (const message of messages.feed(chunk)) {
          const data = decodeVncData(message);
          if (data.length > 0 && !this.push(data)) {
            stream.pause();
          }
        }
      } catch (error) {
        this.destroy(error as Error);
      }
    });
    stream.on("end", () => {
      const failure = messages.complete ? failureIn(end) : new Error("litevirt ended the call within a message");
      if (failure === undefined) {
        this.push(null);
      } else {
        this.destroy(failure);
      }
    });
    const lost = (error?: Error) => {
      if (!stream.readableEnded) {
        this.destroy(error ?? new Error("the connection to litevirt is gone"));
      }
    };
    stream.on("error", lost);
    stream.on("close", () => lost());
    session.on("error", lost);
  }

  override _read(): void {
    this.#stream.resume();
  }

  override _write(data: Buffer, _encoding: unknown, done: (error?: Error | null) => void): void {
    this.#stream.write(encodeVncData(data), done);
  }

  override _final(done: () => void): void {
    this.#stream.end(() => done());
  }

  override _destroy(error: Error | null, done: (error: Error | null) => void): void {
    this.#stream.close(constants.NGHTTP2_CANCEL);
    this.#session.destroy();
    done(error);
  }
}

/** Which console is wanted, and how long its host may take over it. */
export interface ConsoleCall {
  /** The host and port, as the host is to be addressed. */
  authority: string;
  /** Whether the connection is a secure one. */
  isSecure: boolean;
  vmName: string;
  timeoutS: number;
}

/**
 * Ask for the console of a machine over `connection`, which is this call's own.
 *
 * @throws When the host does not have it, does not speak gRPC, or takes too
 *   long. The connection is closed then.
 */
export function proxyVnc(connection: Duplex, call: ConsoleCall): Promise<Duplex> {
  if (!SAYABLE.test(call.vmName)) {
    // Node sends whatever it is given.
    connection.destroy();
    return Promise.reject(new Error("the name of the machine is none that could be sent"));
  }
  return new Promise((resolve, reject) => {
    const session = connect(`${call.isSecure ? "https" : "http"}://${call.authority}`, {
      createConnection: () => connection,
      settings: { enablePush: false, initialWindowSize: WINDOW },
    });
    const fail = (error: Error) => {
      clearTimeout(timer);
      session.destroy();
      connection.destroy();
      reject(error);
    };
    const timer = setTimeout(() => fail(new Error("timed out asking litevirt for the console")), call.timeoutS * 1000);
    session.on("error", fail);
    session.once("connect", () => session.setLocalWindowSize(2 * WINDOW));
    const stream = session.request(
      {
        ":method": "POST",
        ":path": PROXY_VNC,
        "content-type": "application/grpc",
        te: "trailers",
        [VM_NAME]: call.vmName,
      },
      { endStream: false },
    );
    const closed = () => fail(new Error("litevirt closed the connection"));
    stream.on("error", fail).on("close", closed);
    stream.once("response", (headers) => {
      const { ":status": status, "content-type": type = "" } = headers;
      if (status !== 200 || !type.startsWith("application/grpc")) {
        fail(new Error(`the host does not speak gRPC: it answered ${status}`));
      } else if (headers["grpc-status"] !== undefined) {
        // It has ended before it began.
        fail(failureIn(headers) ?? new Error("litevirt ended the call"));
      } else {
        clearTimeout(timer);
        session.off("error", fail);
        stream.off("error", fail).off("close", closed);
        resolve(new ProxyVnc(session, stream));
      }
    });
  });
}
