//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden, loadSpec } from "../testing/golden.ts";
import {
  CAPTURE_HEADER_SIZE,
  CAPTURE_QUEUE_MAX_BYTES,
  CAPTURE_QUEUE_MAXSIZE,
  CAPTURE_SOCKET_MODE,
  CAPTURE_SOCKET_MODES,
  type CaptureFrame,
  CaptureQueue,
  type CaptureReader,
  CaptureShortRead,
  CHANNEL_CONNECT,
  CHANNEL_GEOMETRY,
  CHANNEL_INPUT,
  CHANNEL_STATS,
  CHANNEL_STDIN,
  CHANNEL_STDOUT,
  GEOMETRY_PAYLOAD_SIZE,
  INPUT_MAX_LEN,
  MAX_CAPTURE_FRAME_BYTES,
  parseGeometry,
  parseInputPath,
  readCaptureFrames,
} from "./index.ts";

interface StreamCase {
  name: string;
  stream: string;
  frames: Array<{ channel: number; data: string }>;
  reads: number[];
  closes: number;
}

interface CaptureGolden {
  channels: { stdout: number; stdin: number; connect: number; stats: number; geometry: number };
  max_frame_bytes: number;
  queue_maxsize: number;
  socket_mode: number;
  socket_modes: number[];
  header_size: number;
  streams: StreamCase[];
  backpressure: { maxsize: number; pushed: number; kept: number; first_kept: string; last_kept: string };
}

const golden = loadGolden<CaptureGolden>("ptycapture_golden.json");

/** The corpus writes bytes as latin-1 text, which is byte-for-character. */
function bytes(text: string): Uint8Array {
  return Uint8Array.from([...text].map((character) => character.charCodeAt(0)));
}

function latin1(data: Uint8Array): string {
  return [...data].map((byte) => String.fromCharCode(byte)).join("");
}

/**
 * A reader over a fixed buffer that records every read it was asked for.
 *
 * The record is the point: an over-large frame has to be shown never to have
 * been read, not merely never to have been delivered.
 */
class RecordingReader implements CaptureReader {
  readonly reads: number[] = [];
  #offset = 0;
  readonly #data: Uint8Array;

  constructor(data: Uint8Array) {
    this.#data = data;
  }

  async readExactly(size: number): Promise<Uint8Array> {
    const chunk = this.#data.subarray(this.#offset, this.#offset + size);
    if (chunk.length < size) {
      this.#offset = this.#data.length;
      throw new CaptureShortRead(`want ${size}, got ${chunk.length}`);
    }
    this.#offset += size;
    this.reads.push(size);
    return chunk;
  }
}

/** Read one recorded stream and collect what came out. */
async function drive(record: StreamCase): Promise<{ frames: CaptureFrame[]; reads: number[]; reason: string }> {
  const reader = new RecordingReader(bytes(record.stream));
  const frames: CaptureFrame[] = [];
  const reason = await readCaptureFrames(reader, (frame) => frames.push(frame));
  return { frames, reads: reader.reads, reason };
}

/** A frame as it goes on the wire. */
function frame(channel: number, payload: string): string {
  return header(channel, payload.length) + payload;
}

/** A header claiming `length` bytes. */
function header(channel: number, length: number): string {
  return [channel, (length >>> 24) & 0xff, (length >>> 16) & 0xff, (length >>> 8) & 0xff, length & 0xff]
    .map((byte) => String.fromCharCode(byte))
    .join("");
}

describe("reading captured terminal traffic", () => {
  it.each(golden.streams)("$name", async (record) => {
    const { frames, reads } = await drive(record);
    expect(frames.map((entry) => ({ channel: entry.channel, data: latin1(entry.data) }))).toEqual(record.frames);
    // Which reads were attempted, not only which frames arrived.
    expect(reads).toEqual(record.reads);
  });

  it("never reads the body of an over-large frame", async () => {
    // The whole guard: asking for the body first is what would let a claimed
    // four gigabytes actually be allocated.
    const record = golden.streams.find((entry) => entry.name === "a frame claiming four gigabytes") as StreamCase;
    const { frames, reads, reason } = await drive(record);
    expect(frames).toEqual([]);
    expect(reads).toEqual([CAPTURE_HEADER_SIZE]);
    expect(reason).toBe("frame-too-large");
  });

  it("reads a frame exactly at the cap and refuses one byte more", async () => {
    // Inclusive, so the largest legitimate frame is not the first one dropped.
    const atCap = new RecordingReader(bytes(header(CHANNEL_STDOUT, MAX_CAPTURE_FRAME_BYTES)));
    expect(await readCaptureFrames(atCap, () => undefined)).toBe("ended");
    expect(atCap.reads).toEqual([CAPTURE_HEADER_SIZE]);

    const overCap = new RecordingReader(bytes(header(CHANNEL_STDOUT, MAX_CAPTURE_FRAME_BYTES + 1)));
    expect(await readCaptureFrames(overCap, () => undefined)).toBe("frame-too-large");
  });

  it("keeps the frames it already read before an over-large one", async () => {
    const record = golden.streams.find((entry) => entry.name === "a good frame before an over-large one") as StreamCase;
    const { frames } = await drive(record);
    expect(frames).toHaveLength(1);
    expect(latin1(frames[0]?.data as Uint8Array)).toBe("first");
  });

  it("reads nothing after an over-large one", async () => {
    // The stream is no longer trustworthy: once one length is wrong there is
    // no way to find where the next frame starts.
    const record = golden.streams.find((entry) => entry.name === "a frame after an over-large one") as StreamCase;
    expect((await drive(record)).frames).toEqual([]);
  });

  it("ends quietly when the stream stops mid-frame", async () => {
    // Which is how a capture session ordinarily ends.
    for (const name of ["a header that stops short", "a payload that stops short"]) {
      const record = golden.streams.find((entry) => entry.name === name) as StreamCase;
      const { frames, reason } = await drive(record);
      expect(frames).toEqual([]);
      expect(reason).toBe("ended");
    }
  });

  it("loses its place when a frame lies about its length", async () => {
    // A short frame does not stop the read: the declared length is taken from
    // whatever follows, so the next frame's header is swallowed into this
    // one's payload. The reference's behaviour, pinned because it is the kind
    // of thing a port would 'fix' into a difference.
    const record = golden.streams.find((entry) => entry.name === "a frame after one that stops short") as StreamCase;
    const { frames } = await drive(record);
    expect(frames).toHaveLength(1);
    expect(latin1(frames[0]?.data as Uint8Array)).toHaveLength(10);
    expect(latin1(frames[0]?.data as Uint8Array).startsWith("abc")).toBe(true);
  });

  it("takes an empty payload", async () => {
    const reader = new RecordingReader(bytes(frame(CHANNEL_STDOUT, "")));
    const frames: CaptureFrame[] = [];
    await readCaptureFrames(reader, (entry) => frames.push(entry));
    expect(frames).toEqual([{ channel: CHANNEL_STDOUT, data: new Uint8Array(0) }]);
  });

  it("passes a channel nobody defined through rather than refusing it", async () => {
    // A capture library that learns a new channel must not break a reader
    // that has not.
    const reader = new RecordingReader(bytes(frame(0x7f, "x")));
    const frames: CaptureFrame[] = [];
    await readCaptureFrames(reader, (entry) => frames.push(entry));
    expect(frames[0]?.channel).toBe(0x7f);
  });

  it("names the channels the reference names", () => {
    expect([CHANNEL_STDOUT, CHANNEL_STDIN, CHANNEL_CONNECT, CHANNEL_STATS, CHANNEL_GEOMETRY]).toEqual([
      golden.channels.stdout,
      golden.channels.stdin,
      golden.channels.connect,
      golden.channels.stats,
      golden.channels.geometry,
    ]);
    expect(CAPTURE_HEADER_SIZE).toBe(golden.header_size);
    expect(MAX_CAPTURE_FRAME_BYTES).toBe(golden.max_frame_bytes);
  });

  it("passes on a failure that is not the stream ending", async () => {
    // Only a short read is quiet; a real fault is the caller's to see.
    const broken: CaptureReader = {
      async readExactly(): Promise<Uint8Array> {
        throw new Error("socket error");
      },
    };
    await expect(readCaptureFrames(broken, () => undefined)).rejects.toThrow("socket error");
  });

  it("passes on a failure reading a body, too", async () => {
    let call = 0;
    const broken: CaptureReader = {
      async readExactly(size: number): Promise<Uint8Array> {
        call += 1;
        if (call === 1) {
          return bytes(header(CHANNEL_STDOUT, 4));
        }
        throw new Error(`socket error after ${size}`);
      },
    };
    await expect(readCaptureFrames(broken, () => undefined)).rejects.toThrow("socket error after 4");
  });
});

describe("a reader that has fallen behind", () => {
  it("keeps the newest frames and drops the oldest", async () => {
    // What a viewer wants when something has to go is the most recent screen
    // rather than the stalest.
    const queue = new CaptureQueue();
    for (let index = 0; index < golden.backpressure.pushed; index += 1) {
      queue.push({ channel: CHANNEL_STDOUT, data: bytes(String(index)) });
    }
    expect(queue.size).toBe(golden.backpressure.kept);
    expect(latin1(queue.pop()?.data as Uint8Array)).toBe(golden.backpressure.first_kept);
    let last: CaptureFrame | undefined;
    for (let frame = queue.pop(); frame !== undefined; frame = queue.pop()) {
      last = frame;
    }
    expect(latin1(last?.data as Uint8Array)).toBe(golden.backpressure.last_kept);
  });

  it("holds what the reference holds", () => {
    expect(CAPTURE_QUEUE_MAXSIZE).toBe(golden.queue_maxsize);
    expect(golden.backpressure.maxsize).toBe(CAPTURE_QUEUE_MAXSIZE);
  });

  it("counts what it dropped", () => {
    const queue = new CaptureQueue(2);
    for (const data of ["a", "b", "c", "d"]) {
      queue.push({ channel: CHANNEL_STDOUT, data: bytes(data) });
    }
    expect(queue.dropped).toBe(2);
    expect(queue.size).toBe(2);
    expect(latin1(queue.pop()?.data as Uint8Array)).toBe("c");
  });

  it("holds only so many bytes, and the newest frame whatever its size", () => {
    const queue = new CaptureQueue(10, 4);
    const push = (data: string) => queue.push({ channel: CHANNEL_STDOUT, data: bytes(data) });
    push("ab");
    push("cd");
    expect(queue.dropped).toBe(0);
    push("e");
    expect(queue.dropped).toBe(1);
    push("longer");
    expect([queue.size, queue.dropped]).toEqual([1, 3]);
    expect(latin1(queue.pop()?.data as Uint8Array)).toBe("longer");
    // What was taken is not counted any more.
    push("abcd");
    expect([queue.size, queue.dropped]).toEqual([1, 3]);
    expect(CAPTURE_QUEUE_MAX_BYTES).toBe(64 * 1024 * 1024);
  });

  it("says nothing when there is nothing waiting", () => {
    expect(new CaptureQueue().pop()).toBeUndefined();
  });

  it("drops nothing while there is room", () => {
    const queue = new CaptureQueue(2);
    queue.push({ channel: CHANNEL_STDOUT, data: bytes("a") });
    expect(queue.dropped).toBe(0);
    expect(queue.size).toBe(1);
  });
});

describe("the socket it listens on", () => {
  it("is created at the mode the reference creates it at", () => {
    // This socket carries everything typed and shown.
    expect(CAPTURE_SOCKET_MODE).toBe(golden.socket_mode);
    expect(CAPTURE_SOCKET_MODE).toBe(0o600);
  });

  it("may be created owner-only or owner-and-group, as the reference allows, and no wider", () => {
    expect(CAPTURE_SOCKET_MODES).toEqual(golden.socket_modes);
    expect(CAPTURE_SOCKET_MODES).toEqual([0o600, 0o660]);
  });
});

interface GeometryVector {
  name: string;
  frame: string;
  size: { cols: number; rows: number } | null;
}

/** `capture_geometry_frame` from spec/behavior_vectors.json, generated from the Python reference. */
const geometryVectors = loadSpec<{ capture_geometry_frame: GeometryVector[] }>(
  "behavior_vectors.json",
).capture_geometry_frame;

interface InputVector {
  name: string;
  frame: string;
  path: string | null;
}

/** `capture_input_frame` from spec/behavior_vectors.json, generated from the Python reference. */
const inputVectors = loadSpec<{ capture_input_frame: InputVector[] }>("behavior_vectors.json").capture_input_frame;

function fromHex(text: string): Uint8Array {
  return Uint8Array.from(text.match(/../g) ?? [], (pair) => Number.parseInt(pair, 16));
}

describe("the terminal's size, from whoever owns the pty", () => {
  it("is four bytes: cols then rows, big-endian", () => {
    expect(CHANNEL_GEOMETRY).toBe(0x05);
    expect(GEOMETRY_PAYLOAD_SIZE).toBe(4);
    expect(parseGeometry(Uint8Array.of(0x00, 0x64, 0x00, 0x28))).toEqual({ cols: 100, rows: 40 });
  });

  it.each([
    ["empty", []],
    ["three bytes", [0x00, 0x64, 0x00]],
    ["five bytes", [0x00, 0x64, 0x00, 0x28, 0x00]],
    ["cols over the limit", [0x03, 0xe9, 0x00, 0x28]],
    ["rows over the limit", [0x00, 0x28, 0x03, 0xe9]],
    ["zero cols", [0x00, 0x00, 0x00, 0x28]],
    ["zero rows", [0x00, 0x28, 0x00, 0x00]],
  ])("ignores a payload that is %s", (_name, payload) => {
    expect(parseGeometry(Uint8Array.from(payload))).toBeNull();
  });

  it("has shared vectors to hold it to", () => {
    expect(geometryVectors.length).toBeGreaterThan(0);
  });

  it.each(geometryVectors.map((vector) => [vector.name, vector] as const))(
    "reads the shared vector %s as the reference does",
    async (_name, vector) => {
      const reader = new RecordingReader(fromHex(vector.frame));
      const frames: CaptureFrame[] = [];
      expect(await readCaptureFrames(reader, (entry) => frames.push(entry))).toBe("ended");
      expect(frames).toHaveLength(1);
      expect(frames[0]?.channel).toBe(CHANNEL_GEOMETRY);
      expect(parseGeometry(frames[0]?.data ?? new Uint8Array())).toEqual(vector.size);
    },
  );
});

describe("the producer's keystroke-socket path", () => {
  it("is channel 0x06", () => {
    expect(CHANNEL_INPUT).toBe(0x06);
  });

  it("reads a UTF-8 absolute path", () => {
    const path = "/run/uterm-cap-12345.stdin.sock";
    expect(parseInputPath(Uint8Array.from([...path].map((c) => c.charCodeAt(0))))).toBe(path);
  });

  it("withdraws the path on an empty payload (returns empty string, not null)", () => {
    expect(parseInputPath(new Uint8Array())).toBe("");
  });

  it("ignores non-UTF-8 (returns null)", () => {
    expect(parseInputPath(Uint8Array.of(0x2f, 0x72, 0x75, 0x6e, 0xff, 0xfe))).toBeNull();
  });

  it("ignores a path that is not absolute (returns null)", () => {
    const path = "relative/path.sock";
    expect(parseInputPath(Uint8Array.from([...path].map((c) => c.charCodeAt(0))))).toBeNull();
  });

  it("ignores a path over INPUT_MAX_LEN (returns null)", () => {
    const long = new Uint8Array(INPUT_MAX_LEN + 1);
    long[0] = 0x2f; // "/"
    expect(parseInputPath(long)).toBeNull();
  });

  it("accepts a path of exactly INPUT_MAX_LEN bytes", () => {
    const exact = new Uint8Array(INPUT_MAX_LEN);
    exact[0] = 0x2f; // "/"
    for (let i = 1; i < INPUT_MAX_LEN; i++) {
      exact[i] = 0x61; // "a"
    }
    expect(parseInputPath(exact)).toBe("/" + "a".repeat(INPUT_MAX_LEN - 1));
  });

  it("accepts a single '/' as a degenerate absolute path", () => {
    expect(parseInputPath(Uint8Array.of(0x2f))).toBe("/");
  });

  it("has shared vectors to hold it to", () => {
    expect(inputVectors.length).toBeGreaterThan(0);
  });

  it.each(inputVectors.map((vector) => [vector.name, vector] as const))(
    "reads the shared vector %s as the reference does",
    async (_name, vector) => {
      const reader = new RecordingReader(fromHex(vector.frame));
      const frames: CaptureFrame[] = [];
      expect(await readCaptureFrames(reader, (entry) => frames.push(entry))).toBe("ended");
      expect(frames).toHaveLength(1);
      expect(frames[0]?.channel).toBe(CHANNEL_INPUT);
      expect(parseInputPath(frames[0]?.data ?? new Uint8Array())).toBe(vector.path);
    },
  );
});
