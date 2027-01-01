//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { LocalOverlay } from "../overlay/local.ts";

/** Only the Unix attachment uses this protocol. The PTY and hub never receive prompt traffic. */
const ESCAPE = 0x1d;
const RESIZE = 0x52;

export function validateSize(cols: number, rows: number): void {
  if (!Number.isInteger(cols) || cols < 1 || cols > 512 || !Number.isInteger(rows) || rows < 1 || rows > 256)
    throw new RangeError("worker size must be 1–512 columns and 1–256 rows");
}

/** Escape an input block for the Unix socket returned by attachWorker. */
export function encodeLocalInput(bytes: Uint8Array): Buffer {
  const result = Buffer.alloc(bytes.length * 2);
  let n = 0;
  for (const byte of bytes) {
    result[n++] = byte;
    if (byte === ESCAPE) result[n++] = byte;
  }
  return result.subarray(0, n);
}

export function encodeLocalResize(cols: number, rows: number): Buffer {
  validateSize(cols, rows);
  const frame = Buffer.from([ESCAPE, RESIZE, 0, 0, 0, 0]);
  frame.writeUInt16BE(cols, 2);
  frame.writeUInt16BE(rows, 4);
  return frame;
}

const KEY = 0x4b;
const PROMPT = 0x50;
const END = 0x45;
const MAX_PROMPT_BYTES = 2048;

export function promptFrame(id: number, cols: number, prompt: string): Buffer {
  const raw = Buffer.from(prompt);
  const frame = Buffer.alloc(10 + raw.length);
  frame[0] = ESCAPE;
  frame[1] = PROMPT;
  frame.writeUInt32BE(id, 2);
  frame.writeUInt16BE(cols, 6);
  frame.writeUInt16BE(raw.length, 8);
  raw.copy(frame, 10);
  return frame;
}
export function endFrame(id: number): Buffer {
  const frame = Buffer.from([ESCAPE, END, 0, 0, 0, 0]);
  frame.writeUInt32BE(id, 2);
  return frame;
}
export function encodeLocalKey(id: number, key: string | null): Buffer {
  const raw = Buffer.from(key ?? "");
  if (raw.length > 4 || (key !== null && [...key].length !== 1)) throw new RangeError("expected one key");
  const frame = Buffer.alloc(7 + raw.length);
  frame[0] = ESCAPE;
  frame[1] = KEY;
  frame.writeUInt32BE(id, 2);
  frame[6] = raw.length;
  raw.copy(frame, 7);
  return frame;
}

/** Keep only one incomplete control frame, bounded by the size of a prompt. */
abstract class LocalStream {
  #pending: Buffer = Buffer.alloc(0);
  readonly #send: (bytes: Buffer) => void;
  constructor(send: (bytes: Buffer) => void) {
    this.#send = send;
  }
  abstract frame(bytes: Buffer, op: number): number;
  feed(block: Buffer): void {
    const bytes = this.#pending.length ? Buffer.concat([this.#pending, block]) : block;
    let start = 0;
    let end = 0;
    const data = Buffer.alloc(bytes.length);
    let i = 0;
    while (i < bytes.length) {
      const byte = bytes.readUInt8(i);
      if (byte !== ESCAPE) {
        data[end++] = byte;
        i++;
        continue;
      }
      const op = bytes[i + 1];
      if (op === undefined) break;
      if (op === ESCAPE) {
        data[end++] = ESCAPE;
        i += 2;
        continue;
      }
      if (end > start) this.#send(data.subarray(start, end));
      start = end;
      const size = this.frame(bytes.subarray(i), op);
      if (!size) break;
      i += size;
    }
    if (end > start) this.#send(data.subarray(start, end));
    this.#pending = Buffer.from(bytes.subarray(i));
  }
}

export class LocalInput extends LocalStream {
  readonly #resize: (cols: number, rows: number) => void;
  readonly #key: ((id: number, reply: Buffer) => void) | undefined;
  constructor(
    send: (bytes: Buffer) => void,
    resize: (cols: number, rows: number) => void,
    key?: (id: number, reply: Buffer) => void,
  ) {
    super(send);
    this.#resize = resize;
    this.#key = key;
  }
  frame(bytes: Buffer, op: number): number {
    if (op === KEY && this.#key) {
      if (bytes.length < 7) return 0;
      const len = bytes.readUInt8(6);
      if (len > 4) throw new RangeError("invalid local key length");
      if (bytes.length < 7 + len) return 0;
      this.#key(bytes.readUInt32BE(2), bytes.subarray(7, 7 + len));
      return 7 + len;
    }
    if (op !== RESIZE) throw new RangeError("unknown worker input escape");
    if (bytes.length < 6) return 0;
    const cols = bytes.readUInt16BE(2);
    const rows = bytes.readUInt16BE(4);
    validateSize(cols, rows);
    this.#resize(cols, rows);
    return 6;
  }
}

/** Decode a worker attachment. While a prompt owns input, consume complete reads until its end. */
export class LocalOutput extends LocalStream {
  #active?: { id: number; overlay: LocalOverlay; answered: boolean } | undefined;
  readonly #reply: (bytes: Buffer) => void;
  readonly #draw: (bytes: Buffer) => void;
  constructor(draw: (bytes: Buffer) => void, reply: (bytes: Buffer) => void) {
    super((data) => {
      if (!this.#active) draw(data);
    });
    this.#draw = draw;
    this.#reply = reply;
  }
  frame(bytes: Buffer, op: number): number {
    if (op === END) {
      if (bytes.length < 6) return 0;
      if (this.#active?.id !== bytes.readUInt32BE(2)) throw new RangeError("unexpected prompt end");
      this.close();
      return 6;
    }
    if (op !== PROMPT || this.#active) throw new RangeError("unexpected worker output escape");
    if (bytes.length < 10) return 0;
    const id = bytes.readUInt32BE(2);
    const cols = bytes.readUInt16BE(6);
    const len = bytes.readUInt16BE(8);
    if (len > MAX_PROMPT_BYTES || cols > 512) throw new RangeError("invalid local prompt size");
    if (bytes.length < 10 + len) return 0;
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes.subarray(10, 10 + len));
    const overlay = new LocalOverlay(text, cols);
    this.#active = { id, overlay, answered: false };
    this.#draw(Buffer.from(overlay.draw()));
    return 10 + len;
  }
  /** True when input belongs to a local prompt, including its trailing bytes. */
  consume(data: Buffer): boolean {
    const prompt = this.#active;
    if (!prompt) return false;
    if (!prompt.answered) {
      const result = prompt.overlay.feed(data);
      if (result.kind !== "pending") {
        prompt.answered = true;
        this.#reply(encodeLocalKey(prompt.id, result.key));
      }
    }
    return true;
  }
  close(): void {
    this.#active?.overlay.restore("");
    this.#active = undefined;
  }
}
