//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading the pictures of a PNG, and of an animated one.
 *
 * Every kind of PNG there is, as red, green, blue and opacity of eight bits
 * each. What is packed is unpacked by the platform.
 */

import type { Pause } from "./pauses.ts";
import type { Pixels } from "./resample.ts";

const SIGNATURE = "\x89PNG\r\n\x1a\n";

/** How many numbers a pixel has, by the kind of colour. */
const CHANNELS: Readonly<Record<number, number>> = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 };
/** How many bits such a number may have, by the kind of colour. */
const DEPTHS: Readonly<Record<number, readonly number[]>> = {
  0: [1, 2, 4, 8, 16],
  2: [8, 16],
  3: [1, 2, 4, 8],
  4: [8, 16],
  6: [8, 16],
};
const GRAY = 0;
const RGB = 2;
const PALETTE = 3;

/** The passes of an interlaced picture: the first pixel, and the steps to the next. */
const PASSES: readonly (readonly [number, number, number, number])[] = [
  [0, 0, 8, 8],
  [4, 0, 8, 8],
  [0, 4, 4, 8],
  [2, 0, 4, 4],
  [0, 2, 2, 4],
  [1, 0, 2, 2],
  [0, 1, 1, 2],
];
const ONE_PASS: typeof PASSES = [[0, 0, 1, 1]];

const DISPOSE_BACKGROUND = 1;
const DISPOSE_PREVIOUS = 2;
const BLEND_OVER = 1;

/** One picture of the file, not decoded yet. */
export interface PngPicture {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Seconds until the next one. */
  delay: number;
  disposal: number;
  blend: number;
  packed: Uint8Array<ArrayBuffer>[];
}

/** What a file holds. */
export interface Png {
  width: number;
  height: number;
  depth: number;
  kind: number;
  interlaced: boolean;
  palette: Uint8Array;
  transparency: Uint8Array | undefined;
  pictures: PngPicture[];
}

/** Whether these are the bytes of a PNG. */
export function isPng(data: Uint8Array): boolean {
  return String.fromCharCode(...data.subarray(0, 8)) === SIGNATURE;
}

/** The parts of a file, up to the first that is not whole. */
function* chunks(data: Uint8Array<ArrayBuffer>): Generator<[string, Uint8Array<ArrayBuffer>, DataView]> {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  let at = SIGNATURE.length;
  while (at + 8 <= data.length) {
    const start = at + 8;
    const end = start + view.getUint32(at);
    if (end > data.length) {
      return;
    }
    const body = data.subarray(start, end);
    yield [
      String.fromCharCode(...data.subarray(at + 4, start)),
      body,
      new DataView(body.buffer, body.byteOffset, body.byteLength),
    ];
    at = end + 4;
  }
}

/** What a picture's `fcTL` says of it. */
function pictureOf(about: DataView): PngPicture {
  return {
    width: about.getUint32(4),
    height: about.getUint32(8),
    left: about.getUint32(12),
    top: about.getUint32(16),
    delay: about.getUint16(20) / (about.getUint16(22) || 100),
    disposal: about.getUint8(24),
    blend: about.getUint8(25),
    packed: [],
  };
}

/** What a file holds, without decoding any of its pictures. */
export function readPng(data: Uint8Array<ArrayBuffer>): Png {
  let png: Png | undefined;
  let next: PngPicture | undefined;
  for (const [name, body, view] of chunks(data)) {
    if (name === "IHDR" && body.length >= 13) {
      png = {
        width: view.getUint32(0),
        height: view.getUint32(4),
        depth: view.getUint8(8),
        kind: view.getUint8(9),
        interlaced: view.getUint8(12) === 1,
        palette: new Uint8Array(0),
        transparency: undefined,
        pictures: [],
      };
    } else if (png === undefined) {
      break;
    } else if (name === "PLTE") {
      png.palette = body;
    } else if (name === "tRNS") {
      png.transparency = body;
    } else if (name === "fcTL" && body.length >= 26) {
      next = pictureOf(view);
      png.pictures.push(next);
    } else if (name === "IDAT") {
      if (next === undefined) {
        // One for whoever shows no animations, and a picture of its own here.
        next = { left: 0, top: 0, width: png.width, height: png.height, delay: 0, disposal: 0, blend: 0, packed: [] };
        png.pictures.push(next);
      }
      next.packed.push(body);
    } else if (name === "fdAT") {
      next?.packed.push(body.subarray(4));
    }
  }
  if (png === undefined || !DEPTHS[png.kind]?.includes(png.depth) || png.pictures.length === 0) {
    throw new Error("damaged PNG");
  }
  return png;
}

/** Hands out what is packed, a row at a time. */
class Unpacked {
  readonly #reader: ReadableStreamDefaultReader<Uint8Array>;
  #part = new Uint8Array(0);

  constructor(packed: Uint8Array<ArrayBuffer>[]) {
    this.#reader = new Blob(packed).stream().pipeThrough(new DecompressionStream("deflate")).getReader();
  }

  async take(length: number): Promise<Uint8Array> {
    const row = new Uint8Array(length);
    let filled = 0;
    while (filled < length) {
      if (this.#part.length === 0) {
        const { value } = await this.#reader.read().catch(() => ({ value: undefined }));
        if (value === undefined) {
          throw new Error("truncated PNG");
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

/** Of left, above and above left, the one closest to left + above - above left. */
function nearest(left: number, above: number, corner: number): number {
  const [byLeft, byAbove] = [Math.abs(above - corner), Math.abs(left - corner)];
  const byCorner = Math.abs(left + above - 2 * corner);
  if (byLeft <= byAbove && byLeft <= byCorner) {
    return left;
  }
  return byAbove <= byCorner ? above : corner;
}

/** What each filter adds, by its number. */
const FILTERS: readonly ((left: number, above: number, corner: number) => number)[] = [
  () => 0,
  (left) => left,
  (_left, above) => above,
  (left, above) => (left + above) >> 1,
  nearest,
];

/** Undo a row's filter. Its first byte says which. */
function unfilter(row: Uint8Array, above: Uint8Array, step: number): Uint8Array {
  const filter = FILTERS[row[0] as number];
  if (filter === undefined) {
    throw new Error("damaged PNG");
  }
  const out = row.subarray(1);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = (out[i] as number) + filter(out[i - step] ?? 0, above[i] as number, above[i - step] ?? 0);
  }
  return out;
}

/** Number `index` of a row whose numbers have `depth` bits. */
function sample(row: Uint8Array, index: number, depth: number): number {
  if (depth === 16) {
    return (row[index * 2] as number) * 256 + (row[index * 2 + 1] as number);
  }
  const bit = index * depth;
  return ((row[bit >> 3] as number) >> (8 - depth - (bit & 7))) & (2 ** depth - 1);
}

/** Reads the colour of pixel `x` of a row. */
type PixelOf = (row: Uint8Array, x: number) => readonly [number, number, number, number];

function pixelReader({ depth, kind, palette, transparency }: Png): PixelOf {
  const channels = CHANNELS[kind] as number;
  const most = 2 ** depth - 1;
  const eight = (value: number) => (depth === 16 ? value >> 8 : (value * 255) / most);
  if (kind === PALETTE) {
    return (row, x) => {
      const index = sample(row, x, depth);
      const color = palette.subarray(index * 3, index * 3 + 3);
      return [color[0] ?? 0, color[1] ?? 0, color[2] ?? 0, transparency?.[index] ?? 255];
    };
  }
  const isGray = kind === GRAY || kind === 4;
  const hasOpacity = kind !== GRAY && kind !== RGB;
  /** The one colour that is not drawn, number by number. */
  const colors = hasOpacity ? 0 : channels;
  const hidden =
    transparency !== undefined && colors > 0 && transparency.length >= colors * 2
      ? Array.from({ length: colors }, (_value, i) => sample(transparency, i, 16))
      : undefined;
  return (row, x) => {
    const values = Array.from({ length: channels }, (_value, i) => sample(row, x * channels + i, depth));
    const opacity = hasOpacity ? eight(values[channels - 1] as number) : 255;
    const [red, green, blue] = (isGray ? [values[0], values[0], values[0]] : values) as [number, number, number];
    const isHidden = hidden?.every((value, i) => value === values[i]) === true;
    return [eight(red), eight(green), eight(blue), isHidden ? 0 : opacity];
  };
}

async function decode(png: Png, { width, height, packed }: PngPicture, pause: Pause): Promise<Pixels> {
  const data = new Uint8Array(width * height * 4);
  const bits = (CHANNELS[png.kind] as number) * png.depth;
  const pixelOf = pixelReader(png);
  const unpacked = new Unpacked(packed);
  try {
    for (const [left, top, right, down] of png.interlaced ? PASSES : ONE_PASS) {
      const across = Math.ceil((width - left) / right);
      if (across <= 0) {
        continue;
      }
      const length = Math.ceil((across * bits) / 8);
      let above: Uint8Array = new Uint8Array(length);
      for (let y = top; y < height; y += down) {
        await pause();
        above = unfilter(await unpacked.take(length + 1), above, Math.max(bits >> 3, 1));
        for (let x = 0; x < across; x += 1) {
          data.set(pixelOf(above, x), (y * width + left + x * right) * 4);
        }
      }
    }
  } finally {
    unpacked.end();
  }
  return { width, height, data };
}

/** Draw a pixel over what is there. */
function over(source: Uint8Array, target: Uint8Array): void {
  const [opacity, below] = [source[3] as number, target[3] as number];
  const together = opacity * 255 + below * (255 - opacity);
  if (together === 0) {
    return;
  }
  for (let i = 0; i < 3; i += 1) {
    const mixed = (source[i] as number) * opacity * 255 + (target[i] as number) * below * (255 - opacity);
    target[i] = Math.round(mixed / together);
  }
  target[3] = Math.round(together / 255);
}

/** The screen after each picture. It is the same one each time, and changes with the next. */
export async function* pngScreens(png: Png, pause: Pause): AsyncGenerator<Pixels> {
  const { width, height, pictures } = png;
  const screen: Pixels = { width, height, data: new Uint8Array(width * height * 4) };
  for (const picture of pictures) {
    const { data } = await decode(png, picture, pause);
    const before = picture.disposal === DISPOSE_PREVIOUS ? screen.data.slice() : undefined;
    const rows = Array.from({ length: picture.height }, (_value, y) => {
      const start = ((picture.top + y) * width + picture.left) * 4;
      return screen.data.subarray(start, start + picture.width * 4);
    });
    for (const [y, row] of rows.entries()) {
      await pause();
      const drawn = data.subarray(y * row.length, (y + 1) * row.length);
      if (picture.blend === BLEND_OVER) {
        for (let at = 0; at < row.length; at += 4) {
          over(drawn.subarray(at, at + 4), row.subarray(at, at + 4));
        }
      } else {
        row.set(drawn);
      }
    }
    yield screen;
    if (before !== undefined) {
      screen.data.set(before);
    } else if (picture.disposal === DISPOSE_BACKGROUND) {
      for (const row of rows) {
        row.fill(0);
      }
    }
  }
}
