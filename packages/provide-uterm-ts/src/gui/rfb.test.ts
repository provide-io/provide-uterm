// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

/**
 * The RFB client's handshake, framebuffer tracking, and every refusal.
 *
 * Driven through a scripted duplex rather than a socket: an RFB conversation is
 * a byte sequence, and the interesting cases are the malformed ones a real
 * server will not produce on demand — a truncated stream, a security list
 * without `None`, a ServerInit claiming a 60000-pixel desktop.
 *
 * Held to the same cases as the Python reference's test_rfb_session.py, because
 * the point of a port is that it refuses the same things.
 */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { type LogRecord, setLogSink } from "../telemetry/index.ts";
import {
  ByteReader,
  ENCODING_COPY_RECT,
  ENCODING_RAW,
  encodeKeyEvent,
  encodePointerEvent,
  encodeSetEncodings,
  encodeSetPixelFormat,
  encodeUpdateRequest,
  negotiateSecurity,
  negotiateVersion,
  RfbGraphicalSession,
  type RfbStream,
  readServerInit,
} from "./rfb.ts";
import { encodeRgbaPng, MAX_DIMENSION } from "./session.ts";

/** A duplex that replays a script and records what was written to it. */
class ScriptedStream implements RfbStream {
  readonly written: Buffer[] = [];
  destroyed = false;
  #onData: ((chunk: Buffer) => void) | null = null;
  #onEnd: (() => void) | null = null;
  #onError: ((error: Error) => void) | null = null;
  #pending: Buffer;

  constructor(script: Buffer = Buffer.alloc(0)) {
    this.#pending = script;
  }

  on(event: string, listener: (...args: never[]) => void): this {
    if (event === "data") {
      this.#onData = listener as unknown as (chunk: Buffer) => void;
      // Deliver the script once somebody is listening.
      // Synchronously: a queued delivery loses the race with end() below, and
      // ByteReader buffers whatever arrives, so early is harmless.
      const script = this.#pending;
      this.#pending = Buffer.alloc(0);
      if (script.length > 0) {
        this.#onData?.(script);
      }
    } else if (event === "end") {
      this.#onEnd = listener as unknown as () => void;
    } else if (event === "error") {
      this.#onError = listener as unknown as (error: Error) => void;
    }
    return this;
  }

  /** Push more bytes after construction, for stepwise scripts. */
  push(chunk: Buffer): void {
    this.#onData?.(chunk);
  }

  end(): void {
    this.#onEnd?.();
  }

  fail(error: Error): void {
    this.#onError?.(error);
  }

  write(chunk: Uint8Array): boolean {
    this.written.push(Buffer.from(chunk));
    return true;
  }

  destroy(): void {
    this.destroyed = true;
    // A real socket stops delivering once destroyed, which is what lets a
    // closed session's read loop finish instead of hanging.
    this.#onEnd?.();
  }

  /** Everything written, concatenated. */
  sent(): Buffer {
    return Buffer.concat(this.written);
  }
}

function serverInit(width: number, height: number, name = ""): Buffer {
  const header = Buffer.alloc(24);
  header.writeUInt16BE(width, 0);
  header.writeUInt16BE(height, 2);
  header.writeUInt32BE(name.length, 20);
  return Buffer.concat([header, Buffer.from(name, "ascii")]);
}

function rawUpdate(x: number, y: number, w: number, h: number, pixels: Buffer): Buffer {
  const head = Buffer.alloc(4);
  head.writeUInt8(0, 0);
  head.writeUInt16BE(1, 2);
  const rect = Buffer.alloc(12);
  rect.writeUInt16BE(x, 0);
  rect.writeUInt16BE(y, 2);
  rect.writeUInt16BE(w, 4);
  rect.writeUInt16BE(h, 6);
  rect.writeInt32BE(ENCODING_RAW, 8);
  return Buffer.concat([head, rect, pixels]);
}

/** An update of one rectangle, `[x, y, width, height]`, without what its encoding puts behind it. */
function oneRect(rect: [number, number, number, number], encoding: number): Buffer {
  const update = Buffer.alloc(16);
  update.writeUInt16BE(1, 2);
  for (const [index, value] of rect.entries()) {
    update.writeUInt16BE(value, 4 + 2 * index);
  }
  update.writeInt32BE(encoding, 12);
  return update;
}

/** A full handshake script ending in ServerInit. */
function handshake(width: number, height: number): Buffer {
  return Buffer.concat([
    Buffer.from("RFB 003.008\n", "ascii"),
    Buffer.from([1, 1]),
    Buffer.from([0, 0, 0, 0]),
    serverInit(width, height),
  ]);
}

describe("framing primitives", () => {
  it("reassembles a dribbled stream", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    const pending = reader.read(4);
    stream.push(Buffer.from([1, 2]));
    stream.push(Buffer.from([3, 4]));
    expect([...(await pending)]).toEqual([1, 2, 3, 4]);
  });

  it("serves a read that is already buffered without waiting", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    stream.push(Buffer.from([9, 8, 7]));
    expect([...(await reader.read(2))]).toEqual([9, 8]);
  });

  it("rejects a read outstanding when the stream ends", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    const pending = reader.read(4);
    stream.end();
    await expect(pending).rejects.toThrow("RFB stream ended");
  });

  it("rejects a read attempted after the stream has already ended", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    stream.end();
    await expect(reader.read(1)).rejects.toThrow("RFB stream ended");
  });

  it("hands over what is buffered in order, and leaves the rest for the next read", async () => {
    const stream = new ScriptedStream(Buffer.from([1, 2, 3, 4, 5]));
    const reader = new ByteReader(stream);
    expect([...(await reader.read(2))]).toEqual([1, 2]);
    expect([...(await reader.read(3))]).toEqual([3, 4, 5]);
    const waiting = reader.read(1);
    stream.push(Buffer.from([6, 7]));
    expect([...(await waiting)]).toEqual([6]);
    stream.end();
    // What arrived before the end is still read.
    expect([...(await reader.read(1))]).toEqual([7]);
    await expect(reader.read(1)).rejects.toThrow("RFB stream ended");
  });

  it("fails a read with what the stream failed with", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    const pending = reader.read(1);
    stream.fail(new Error("connection reset"));
    await expect(pending).rejects.toThrow("connection reset");
  });

  it("encodes the wire messages as RFB specifies", () => {
    const pixelFormat = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
    expect([...encodeSetPixelFormat()]).toEqual([0, 0, 0, 0, ...pixelFormat]);
    expect([...encodeSetEncodings()]).toEqual([2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1]);
    expect([...encodeUpdateRequest(800, 600, true)]).toEqual([3, 1, 0, 0, 0, 0, 3, 32, 2, 88]);
    expect([...encodeUpdateRequest(800, 600, false)]).toEqual([3, 0, 0, 0, 0, 0, 3, 32, 2, 88]);
  });

  it("encodes input events to the documented layout", () => {
    expect([...encodePointerEvent(10, 20, 1)]).toEqual([5, 1, 0, 10, 0, 20]);
    // Negative coordinates clamp rather than wrapping into a huge u16.
    expect([...encodePointerEvent(-5, -5, 0xffff)]).toEqual([5, 0xff, 0, 0, 0, 0]);
    expect([...encodeKeyEvent(0xff0d, true)]).toEqual([4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
    expect(encodeKeyEvent(0xff0d, false)[1]).toBe(0);
  });
});

describe("version and security", () => {
  it("prefers 3.8 when the server offers it", async () => {
    const stream = new ScriptedStream(Buffer.from("RFB 003.008\n", "ascii"));
    const reader = new ByteReader(stream);
    expect(await negotiateVersion(reader, stream)).toBe("RFB 003.008\n");
    expect(stream.sent().toString("ascii")).toBe("RFB 003.008\n");
  });

  it("echoes what an older server offered", async () => {
    const stream = new ScriptedStream(Buffer.from("RFB 003.003\n", "ascii"));
    const reader = new ByteReader(stream);
    expect(await negotiateVersion(reader, stream)).toBe("RFB 003.003\n");
    expect(stream.sent().toString("ascii")).toBe("RFB 003.003\n");
  });

  it("refuses a peer that is not speaking RFB at all", async () => {
    const stream = new ScriptedStream(Buffer.from("HTTP/1.1 200", "ascii"));
    const reader = new ByteReader(stream);
    await expect(negotiateVersion(reader, stream)).rejects.toThrow('not an RFB server: "HTTP/1.1 200"');
  });

  it("selects None and reads the 3.8 security result", async () => {
    const stream = new ScriptedStream(Buffer.concat([Buffer.from([2, 1, 2]), Buffer.from([0, 0, 0, 0])]));
    const reader = new ByteReader(stream);
    await negotiateSecurity(reader, stream, "RFB 003.008\n");
    expect([...stream.sent()]).toEqual([1]);
  });

  it("does not consume a security result on 3.7", async () => {
    const stream = new ScriptedStream(Buffer.from([1, 1]));
    const reader = new ByteReader(stream);
    await negotiateSecurity(reader, stream, "RFB 003.007\n");
    expect([...stream.sent()]).toEqual([1]);
  });

  it("treats an empty security list as the server refusing", async () => {
    const stream = new ScriptedStream(Buffer.from([0]));
    const reader = new ByteReader(stream);
    await expect(negotiateSecurity(reader, stream, "RFB 003.008\n")).rejects.toThrow("offered no types");
  });

  it("refuses a server without type None and says what it offered", async () => {
    const stream = new ScriptedStream(Buffer.from([3, 16, 2, 5]));
    const reader = new ByteReader(stream);
    await expect(negotiateSecurity(reader, stream, "RFB 003.008\n")).rejects.toThrow(
      "RFB server does not offer security type None (offered 2, 5, 16)",
    );
    expect(stream.written).toEqual([]);
  });

  it("treats a non-zero security result as a rejection", async () => {
    const stream = new ScriptedStream(Buffer.concat([Buffer.from([1, 1]), Buffer.from([0, 0, 0, 1])]));
    const reader = new ByteReader(stream);
    await expect(negotiateSecurity(reader, stream, "RFB 003.008\n")).rejects.toThrow("security rejected");
  });

  it("accepts None on 3.3 and refuses anything else", async () => {
    const ok = new ScriptedStream(Buffer.from([0, 0, 0, 1]));
    await negotiateSecurity(new ByteReader(ok), ok, "RFB 003.003\n");

    const bad = new ScriptedStream(Buffer.from([0, 0, 0, 2]));
    await expect(negotiateSecurity(new ByteReader(bad), bad, "RFB 003.003\n")).rejects.toThrow(
      "unsupported RFB security type 2",
    );
  });
});

describe("ServerInit", () => {
  it("returns the dimensions and consumes the desktop name", async () => {
    const stream = new ScriptedStream(serverInit(640, 480, "desktop"));
    const reader = new ByteReader(stream);
    expect(await readServerInit(reader)).toEqual([640, 480]);
    stream.push(Buffer.from([7]));
    expect([...(await reader.read(1))]).toEqual([7]);
  });

  it("takes the largest screen and the longest name that are allowed", async () => {
    const stream = new ScriptedStream(serverInit(MAX_DIMENSION, MAX_DIMENSION, "n".repeat(4096)));
    expect(await readServerInit(new ByteReader(stream))).toEqual([MAX_DIMENSION, MAX_DIMENSION]);
  });

  it.each([
    [0, 480],
    [640, 0],
    [MAX_DIMENSION + 1, 480],
    [640, MAX_DIMENSION + 1],
  ])("refuses a hostile ServerInit of %ix%i", async (width, height) => {
    const stream = new ScriptedStream(serverInit(width, height));
    await expect(readServerInit(new ByteReader(stream))).rejects.toThrow(
      `RFB framebuffer dimensions out of range: ${width}x${height}`,
    );
  });

  it("refuses an overlong desktop name", async () => {
    const header = Buffer.alloc(24);
    header.writeUInt16BE(64, 0);
    header.writeUInt16BE(64, 2);
    header.writeUInt32BE(4097, 20);
    const stream = new ScriptedStream(header);
    await expect(readServerInit(new ByteReader(stream))).rejects.toThrow("desktop name too long");
  });
});

describe("the session", () => {
  async function settled(script: Buffer, width = 4, height = 2): Promise<RfbGraphicalSession> {
    const stream = new ScriptedStream(script);
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), width, height);
    stream.end();
    await session.settled;
    return session;
  }

  it("lands a raw rectangle in the framebuffer as RGBA", async () => {
    // One blue pixel, sent BGRA as the negotiated pixel format specifies.
    const session = await settled(rawUpdate(1, 0, 1, 1, Buffer.from([255, 0, 0, 0])));
    expect([...session.screenshot().pixels.slice(4, 8)]).toEqual([0, 0, 255, 255]);
  });

  it("returns a copy from screenshot, not the live buffer", async () => {
    const session = await settled(rawUpdate(0, 0, 1, 1, Buffer.from([1, 2, 3, 4])));
    const first = session.screenshot();
    first.pixels[0] = 99;
    expect(session.screenshot().pixels[0]).not.toBe(99);
  });

  it("skips a zero-area rectangle rather than reading a payload", async () => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(1, 2);
    const rect = Buffer.alloc(12);
    rect.writeInt32BE(ENCODING_RAW, 8);
    const session = await settled(Buffer.concat([head, rect]));
    expect(session.screenshot().pixels[0]).toBe(0);
  });

  it("consumes a copyrect's source coordinates exactly", async () => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(2, 2);
    const copy = Buffer.alloc(12);
    copy.writeUInt16BE(1, 4);
    copy.writeUInt16BE(1, 6);
    copy.writeInt32BE(ENCODING_COPY_RECT, 8);
    const raw = Buffer.alloc(12);
    raw.writeUInt16BE(1, 4);
    raw.writeUInt16BE(1, 6);
    raw.writeInt32BE(ENCODING_RAW, 8);
    // The raw rect only decodes if the copyrect payload was consumed exactly.
    const session = await settled(
      Buffer.concat([head, copy, Buffer.from([0, 2, 0, 1]), raw, Buffer.from([9, 9, 9, 9])]),
    );
    expect(session.screenshot().pixels[0]).toBe(9);
  });

  it("refuses a rectangle outside the framebuffer", async () => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(1, 2);
    const rect = Buffer.alloc(12);
    rect.writeUInt16BE(3, 0);
    rect.writeUInt16BE(4, 4);
    rect.writeUInt16BE(1, 6);
    rect.writeInt32BE(ENCODING_RAW, 8);
    const session = await settled(Buffer.concat([head, rect]));
    expect(session.screenshot().pixels[0]).toBe(0);
  });

  it("stops on an encoding it did not negotiate", async () => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(1, 2);
    const rect = Buffer.alloc(12);
    rect.writeUInt16BE(1, 4);
    rect.writeUInt16BE(1, 6);
    rect.writeInt32BE(7, 8);
    const after = rawUpdate(0, 0, 1, 1, Buffer.from([9, 9, 9, 9]));
    const session = await settled(Buffer.concat([head, rect, after]));
    expect(session.screenshot().pixels[0]).toBe(0);
  });

  it.each([
    [4096, 9],
    [4097, 0],
  ])("of %i rectangles in one update, the last pixel is %i", async (count, last) => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(count, 2);
    const pixel = rawUpdate(0, 0, 1, 1, Buffer.from([9, 9, 9, 9])).subarray(4);
    const session = await settled(Buffer.concat([head, ...Array(count).fill(pixel)]));
    expect(session.screenshot().pixels[0]).toBe(last);
  });

  /** ServerCutText that says it is `length` long, with `text` behind it. */
  function cutText(length: number, text: Uint8Array): Buffer {
    const head = Buffer.alloc(8);
    head.writeUInt8(3, 0);
    head.writeUInt32BE(length, 4);
    return Buffer.concat([head, text]);
  }

  it.each([
    ["Bell", Buffer.from([2])],
    ["ServerCutText", cutText(5, Buffer.from("hello"))],
    ["ServerCutText with nothing in it", cutText(0, Buffer.alloc(0))],
    ["the longest ServerCutText", cutText(1 << 20, Buffer.alloc(1 << 20, 0))],
    ["SetColourMapEntries", Buffer.concat([Buffer.from([1, 0, 0, 7, 0, 2]), Buffer.alloc(12, 9)])],
  ])("keeps tracking the screen past %s", async (_name, message) => {
    const update = rawUpdate(0, 0, 1, 1, Buffer.from([10, 20, 30, 0]));
    const session = await settled(Buffer.concat([message, message, update]));
    expect([...session.screenshot().pixels.subarray(0, 4)]).toEqual([30, 20, 10, 255]);
  });

  it.each([
    ["a ServerCutText over the limit", cutText((1 << 20) + 1, Buffer.alloc((1 << 20) + 1))],
    ["a message it does not know", Buffer.from([250])],
  ])("ends the loop on %s", async (_name, message) => {
    const update = rawUpdate(0, 0, 1, 1, Buffer.from([10, 20, 30, 0]));
    const session = await settled(Buffer.concat([message, update]));
    expect(session.screenshot().pixels[0]).toBe(0);
  });

  it.each([
    ["too many rectangles", Buffer.from([0, 0, 0x10, 0x01]), "RFB rectangle count too large: 4097"],
    ["a message it does not know", Buffer.from([250]), "unknown RFB server message: 250"],
    ["a cut text over the limit", cutText((1 << 20) + 1, Buffer.alloc(0)), "ServerCutText too large: 1048577"],
    ["a rectangle off the screen", oneRect([3, 0, 2, 1], ENCODING_RAW), "RFB rect out of bounds: 3,0 2x1"],
    ["another encoding", oneRect([0, 0, 1, 1], 7), "RFB encoding not negotiated: 7"],
    [
      "a copy of what is off the screen",
      Buffer.concat([oneRect([0, 0, 2, 1], ENCODING_COPY_RECT), Buffer.from([0, 3, 0, 1])]),
      "RFB copy source out of bounds: 3,1 2x1",
    ],
    ["the end", Buffer.alloc(0), "RFB stream ended"],
  ])("says in the log what it stopped for: %s", async (_what, message, error) => {
    const lines: LogRecord[] = [];
    onTestFinished(setLogSink((line) => void lines.push(line)));
    await settled(message);
    expect(lines).toMatchObject([
      { name: "provide.uterm.server.gui", level: "info", msg: "rfb_read_loop_ended", fields: { error } },
    ]);
  });

  it("says nothing when it was told to stop", async () => {
    const lines: LogRecord[] = [];
    onTestFinished(setLogSink((line) => void lines.push(line)));
    const stream = new ScriptedStream();
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 4, 2);
    session.close();
    await session.settled;
    expect(lines).toEqual([]);
  });

  it("passes over an empty rectangle in whatever encoding, as those that only tell something are", async () => {
    const update = rawUpdate(0, 0, 1, 1, Buffer.from([10, 20, 30, 0]));
    const session = await settled(Buffer.concat([oneRect([0, 0, 0, 0], -239), update]));
    expect(session.screenshot().pixels[0]).toBe(30);
  });

  it("reads nothing where nothing is left of a cut text", async () => {
    const stream = new ScriptedStream(cutText(131_072, Buffer.alloc(131_072)));
    const reader = new ByteReader(stream);
    const read = vi.spyOn(reader, "read");
    const session = new RfbGraphicalSession(stream, reader, 4, 2);
    stream.end();
    await session.settled;
    expect(read.mock.calls.flat()).toEqual([1, 7, 65_536, 65_536, 1]);
  });

  it("holds no more than one chunk of a cut text it is reading past", async () => {
    const stream = new ScriptedStream();
    const reader = new ByteReader(stream);
    const session = new RfbGraphicalSession(stream, reader, 4, 2);
    const read = vi.spyOn(reader, "read");
    stream.push(cutText(200_000, Buffer.alloc(200_000)));
    stream.push(rawUpdate(0, 0, 1, 1, Buffer.from([10, 20, 30, 0])));
    stream.end();
    await session.settled;
    expect(session.screenshot().pixels[0]).toBe(30);
    const chunks = read.mock.calls.map(([count]) => count).filter((count) => count > 12);
    expect(chunks).toEqual([65_536, 65_536, 65_536, 3392]);
  });

  it("writes input to the wire and refuses it after close", async () => {
    const stream = new ScriptedStream();
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 4, 2);
    session.injectPointer(3, 1, 1);
    session.injectKey(0xff0d, true);
    expect(stream.sent()).toEqual(Buffer.concat([encodePointerEvent(3, 1, 1), encodeKeyEvent(0xff0d, true)]));

    session.close();
    expect(stream.destroyed).toBe(true);
    expect(() => session.injectPointer(0, 0, 0)).toThrow("RFB session is closed");
    await session.settled;
  });

  it("asks for an incremental update after each batch of rectangles", async () => {
    const stream = new ScriptedStream(rawUpdate(0, 0, 1, 1, Buffer.from([1, 1, 1, 0])));
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 4, 2);
    stream.end();
    await session.settled;
    expect(stream.sent().includes(encodeUpdateRequest(4, 2, true))).toBe(true);
  });
});

describe("a copied rectangle", () => {
  /** A 3x3 screen whose blue channel reads 1 to 9, in reading order. */
  const numbered = rawUpdate(0, 0, 3, 3, Buffer.from([1, 2, 3, 4, 5, 6, 7, 8, 9].flatMap((n) => [n, 0, 0, 0])));
  /** Blacks out the first pixel, if anything is still reading. */
  const after = rawUpdate(0, 0, 1, 1, Buffer.alloc(4));

  /** An update carrying one CopyRect. */
  function copyUpdate(from: number[], to: number[]): Buffer {
    const message = Buffer.alloc(20);
    message.writeUInt16BE(1, 2);
    to.forEach((value, index) => {
      message.writeUInt16BE(value, 4 + index * 2);
    });
    message.writeInt32BE(ENCODING_COPY_RECT, 12);
    message.writeUInt16BE(from[0] as number, 16);
    message.writeUInt16BE(from[1] as number, 18);
    return message;
  }

  async function play(...script: Buffer[]): Promise<{ pixels: Uint8Array; blues: string; requests: number }> {
    const stream = new ScriptedStream(Buffer.concat(script));
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 3, 3);
    stream.end();
    await session.settled;
    const { pixels } = session.screenshot();
    const blue = [...pixels].filter((_, index) => index % 4 === 2).join("");
    return { pixels, blues: blue.replace(/(...)(?=.)/g, "$1/"), requests: stream.written.length };
  }

  it.each([
    ["apart", [0, 0], [2, 2, 1, 1], "123/456/781"],
    ["down onto itself", [0, 0], [0, 1, 3, 2], "123/123/456"],
    ["up onto itself", [0, 1], [0, 0, 3, 2], "456/789/789"],
    ["right onto itself", [0, 0], [1, 0, 2, 3], "112/445/778"],
    ["left onto itself", [1, 0], [0, 0, 2, 3], "233/566/899"],
    ["down and right", [0, 0], [1, 1, 2, 2], "123/412/745"],
    ["up and left", [1, 1], [0, 0, 2, 2], "563/896/789"],
    ["down and left", [1, 0], [0, 1, 2, 2], "123/236/569"],
    ["up and right", [0, 1], [1, 0, 2, 2], "145/478/789"],
    ["onto itself exactly", [0, 0], [0, 0, 3, 3], "123/456/789"],
  ])("may overlap its source: %s", async (_name, from, to, expected) => {
    const { pixels, blues, requests } = await play(numbered, copyUpdate(from, to));
    expect(blues).toBe(expected);
    expect([...pixels].filter((_, index) => index % 4 === 3)).toEqual(Array(9).fill(255));
    expect(requests).toBe(2);
  });

  it.each([
    ["source partly outside, to the right", [2, 0], [0, 0, 2, 1]],
    ["source partly outside, below", [0, 2], [0, 0, 1, 2]],
    ["source wholly to the right", [3, 0], [0, 0, 1, 1]],
    ["source wholly below", [0, 3], [0, 0, 1, 1]],
    ["source as far as can be", [65535, 65535], [0, 0, 1, 1]],
    ["destination partly outside, to the right", [0, 0], [2, 0, 2, 1]],
    ["destination partly outside, below", [0, 0], [0, 2, 1, 2]],
    ["destination wholly outside", [0, 0], [3, 0, 1, 1]],
    ["destination as far as can be", [0, 0], [65535, 65535, 1, 1]],
    ["destination as large as can be", [0, 0], [0, 0, 65535, 65535]],
  ])("ends the session when it leaves the screen: %s", async (_name, from, to) => {
    const { blues, requests } = await play(numbered, copyUpdate(from, to), after);
    expect(blues).toBe("123/456/789");
    expect(requests).toBe(1);
  });

  it.each([
    [0, 0],
    [0, 1],
    [1, 0],
  ])("names a source even when it is %ix%i", async (w, h) => {
    const { blues, requests } = await play(numbered, copyUpdate([9, 9], [0, 0, w, h]), after);
    expect(blues).toBe("023/456/789");
    expect(requests).toBe(3);
  });

  it("draws nothing when it is cut short", async () => {
    const { blues } = await play(numbered, copyUpdate([0, 0], [2, 2, 1, 1]).subarray(0, 19));
    expect(blues).toBe("123/456/789");
  });
});

describe("the colours of a screenshot", () => {
  it("are the ones the server sent, and opaque", async () => {
    // Red, green and blue in the pixel format asked for: blue first, no alpha.
    const sent = Buffer.from([0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0]);
    const stream = new ScriptedStream(rawUpdate(0, 0, 3, 1, sent));
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 3, 1);
    stream.end();
    await session.settled;
    const pixels = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
    expect([...session.screenshot().pixels]).toEqual(pixels);
    expect(encodeRgbaPng(3, 1, session.screenshot().pixels)).toEqual(encodeRgbaPng(3, 1, Uint8Array.from(pixels)));
  });
});

describe("the handshake over a stream", () => {
  it("completes the handshake and asks for a full update first", async () => {
    const stream = new ScriptedStream(handshake(8, 4));
    const session = await RfbGraphicalSession.over(stream);

    expect([session.width, session.height]).toEqual([8, 4]);
    const version = Buffer.from("RFB 003.008\n", "ascii");
    const [none, shared] = [Buffer.from([1]), Buffer.from([1])];
    const asked = [encodeSetPixelFormat(), encodeSetEncodings(), encodeUpdateRequest(8, 4, false)];
    expect(stream.written).toEqual([version, none, shared, ...asked]);
    session.close();
  });

  it("destroys the stream when the handshake fails", async () => {
    const stream = new ScriptedStream(Buffer.from("HTTP/1.1 200", "ascii"));
    await expect(RfbGraphicalSession.over(stream)).rejects.toThrow("not an RFB server");
    expect(stream.destroyed).toBe(true);
  });

  it("takes no more input once the console has gone", async () => {
    const stream = new ScriptedStream(handshake(8, 4));
    const session = await RfbGraphicalSession.over(stream);
    stream.end();
    await session.settled;
    expect(() => session.injectKey(0xff0d, true)).toThrow("RFB session is closed");
  });

  it("does not ask for another update once closed mid-batch", async () => {
    const stream = new ScriptedStream();
    const session = new RfbGraphicalSession(stream, new ByteReader(stream), 4, 2);
    // A complete update, then close before the loop reaches its request.
    stream.push(rawUpdate(0, 0, 1, 1, Buffer.from([5, 5, 5, 0])));
    session.close();
    await session.settled;
    expect(stream.sent().includes(encodeUpdateRequest(4, 2, true))).toBe(false);
  });
});
