//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Worker output remains raw. In local input Ctrl+] introduces a quoted byte or window size. */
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

/** Retain at most the five bytes of one unfinished resize, per attachment. */
export class LocalInput {
  #pending: Buffer = Buffer.alloc(0);
  readonly #send: (bytes: Buffer) => void;
  readonly #resize: (cols: number, rows: number) => void;
  constructor(send: (bytes: Buffer) => void, resize: (cols: number, rows: number) => void) {
    this.#send = send;
    this.#resize = resize;
  }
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
      if (op !== RESIZE) throw new RangeError("unknown worker input escape");
      if (bytes.length - i < 6) break;
      const cols = bytes.readUInt16BE(i + 2);
      const rows = bytes.readUInt16BE(i + 4);
      validateSize(cols, rows);
      if (end > start) this.#send(data.subarray(start, end));
      start = end;
      this.#resize(cols, rows);
      i += 6;
    }
    if (end > start) this.#send(data.subarray(start, end));
    this.#pending = Buffer.from(bytes.subarray(i));
  }
}
