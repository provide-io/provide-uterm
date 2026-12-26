//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the formats of pictures have in common: bytes that are packed, and numbers of a few bits. */

/** Hands out what is packed, as much at a time as is asked for. */
export class Unpacked {
  readonly #reader: ReadableStreamDefaultReader<Uint8Array>;
  readonly #truncated: string;
  #part = new Uint8Array(0);

  /** @param truncated What is said when there is less in it than is asked for. */
  constructor(packed: Uint8Array<ArrayBuffer>[], truncated: string) {
    this.#truncated = truncated;
    this.#reader = new Blob(packed).stream().pipeThrough(new DecompressionStream("deflate")).getReader();
  }

  async take(length: number): Promise<Uint8Array> {
    const row = new Uint8Array(length);
    let filled = 0;
    while (filled < length) {
      if (this.#part.length === 0) {
        const { value } = await this.#reader.read().catch(() => ({ value: undefined }));
        if (value === undefined) {
          throw new Error(this.#truncated);
        }
        this.#part = new Uint8Array(value);
      }
      const some = this.#part.subarray(0, length - filled);
      row.set(some, filled);
      filled += some.length;
      this.#part = this.#part.subarray(some.length);
    }
    return row;
  }

  end(): void {
    this.#reader.cancel().catch(() => undefined);
  }
}

/** Number `index` of a row whose numbers have `depth` bits. */
export function sample(row: Uint8Array, index: number, depth: number): number {
  if (depth === 16) {
    return (row[index * 2] as number) * 256 + (row[index * 2 + 1] as number);
  }
  const bit = index * depth;
  return ((row[bit >> 3] as number) >> (8 - depth - (bit & 7))) & (2 ** depth - 1);
}
