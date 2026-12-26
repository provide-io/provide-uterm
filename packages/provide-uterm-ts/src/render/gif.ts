//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading the pictures of a GIF.
 *
 * A picture may cover a part of the screen only, and says what becomes of that
 * part before the next one is drawn. All of it comes out as Pillow has it.
 */

import type { Pause } from "./pauses.ts";
import type { Pixels } from "./resample.ts";

const HEADER_LENGTH = 13;
const EXTENSION = 0x21;
const GRAPHIC_CONTROL = 0xf9;
const PICTURE = 0x2c;

/** How a picture leaves its place. Below it, as it is; above, with what was there before. */
const DISPOSE_UNSAID = 0;
const DISPOSE_BACKGROUND = 2;

/** The longest code, in bits. */
const MAX_CODE_BITS = 12;

type Color = readonly [number, number, number, number];
const NOTHING: Color = [0, 0, 0, 0];

/** One picture of the file, not decoded yet. */
export interface GifPicture {
  left: number;
  top: number;
  width: number;
  height: number;
  interlaced: boolean;
  /** Three bytes for each colour. */
  colors: Uint8Array;
  /** Which colour is not drawn, if there is one. */
  hidden: number | undefined;
  disposal: number;
  /** Seconds/100 until the next one. */
  delay: number;
  codeBits: number;
  codes: Uint8Array;
}

/** What a file holds. */
export interface Gif {
  width: number;
  height: number;
  background: number;
  pictures: GifPicture[];
}

/** Whether these are the bytes of a GIF. */
export function isGif(data: Uint8Array): boolean {
  return /^GIF8[79]a$/.test(String.fromCharCode(...data.subarray(0, 6)));
}

/** Reads a file from its beginning to its end. Beyond that, everything is 0. */
class Reader {
  readonly #data: Uint8Array;
  at: number;

  constructor(data: Uint8Array, at: number) {
    this.#data = data;
    this.at = at;
  }

  byte(): number {
    this.at += 1;
    return this.#data[this.at - 1] ?? 0;
  }

  short(): number {
    return this.byte() + 256 * this.byte();
  }

  bytes(length: number): Uint8Array {
    this.at += length;
    return this.#data.subarray(this.at - length, this.at);
  }

  /** The colour table that `flags` announce, if they do. */
  colors(flags: number): Uint8Array | undefined {
    return (flags & 0x80) === 0 ? undefined : this.bytes(3 * 2 ** ((flags & 7) + 1));
  }

  /** The blocks up to the empty one, as one. */
  blocks(): Uint8Array {
    const parts: Uint8Array[] = [];
    let length = 0;
    for (let size = this.byte(); size !== 0; size = this.byte()) {
      const part = this.bytes(size);
      parts.push(part);
      length += part.length;
    }
    const whole = new Uint8Array(length);
    let at = 0;
    for (const part of parts) {
      whole.set(part, at);
      at += part.length;
    }
    return whole;
  }
}

/**
 * What a file holds, without decoding any of its pictures.
 *
 * @param most The most pictures to look for: there is one more in what comes back when it has more.
 */
export function readGif(data: Uint8Array, most: number): Gif {
  const reader = new Reader(data, 6);
  const width = reader.short();
  const height = reader.short();
  const flags = reader.byte();
  const background = reader.byte();
  reader.at = HEADER_LENGTH;
  const shared = reader.colors(flags) ?? new Uint8Array(0);
  const pictures: GifPicture[] = [];
  let control = { hidden: undefined as number | undefined, disposal: DISPOSE_UNSAID, delay: 0 };
  let disposal = DISPOSE_UNSAID;
  while (pictures.length <= most) {
    const kind = reader.byte();
    if (kind === EXTENSION) {
      const label = reader.byte();
      const block = reader.blocks();
      if (label === GRAPHIC_CONTROL) {
        const [about = 0, low = 0, high = 0, hidden = 0] = block;
        control = {
          hidden: (about & 1) === 0 ? undefined : hidden,
          disposal: (about >> 2) & 7,
          delay: low + 256 * high,
        };
      }
    } else if (kind === PICTURE) {
      const [left, top] = [reader.short(), reader.short()];
      const size = { width: reader.short(), height: reader.short() };
      const about = reader.byte();
      const colors = reader.colors(about) ?? shared;
      // Where none is said, the one before it holds.
      disposal = control.disposal || disposal;
      const codeBits = reader.byte();
      const interlaced = (about & 0x40) !== 0;
      pictures.push({ left, top, ...size, interlaced, colors, ...control, disposal, codeBits, codes: reader.blocks() });
      control = { hidden: undefined, disposal: DISPOSE_UNSAID, delay: 0 };
    } else {
      break;
    }
  }
  return { width, height, background, pictures };
}

/** Undo the compression (LZW): the number of each pixel's colour. */
async function decode({ codes, codeBits, width, height }: GifPicture, pause: Pause): Promise<Uint8Array> {
  if (codeBits < 1 || codeBits >= MAX_CODE_BITS) {
    throw new Error("damaged GIF");
  }
  const out = new Uint8Array(width * height);
  const clear = 2 ** codeBits;
  const end = clear + 1;
  // Each code stands for what another one does and one pixel more.
  const before = new Uint16Array(2 ** MAX_CODE_BITS);
  const last = new Uint8Array(2 ** MAX_CODE_BITS);
  const length = new Uint16Array(2 ** MAX_CODE_BITS).fill(1);
  for (let code = 0; code < clear; code += 1) {
    last[code] = code;
  }
  let known = end + 1;
  let bits = codeBits + 1;
  let previous: number | undefined;
  let [held, holding, at, written] = [0, 0, 0, 0];

  while (written < out.length) {
    while (holding < bits) {
      if (at >= codes.length) {
        throw new Error("truncated GIF");
      }
      held |= (codes[at] as number) << holding;
      holding += 8;
      at += 1;
    }
    await pause();
    const code = held & (2 ** bits - 1);
    held >>= bits;
    holding -= bits;
    if (code === end) {
      throw new Error("truncated GIF");
    }
    if (code === clear) {
      known = end + 1;
      bits = codeBits + 1;
      previous = undefined;
      continue;
    }
    if (code > known || (code === known && previous === undefined)) {
      throw new Error("damaged GIF");
    }
    if (previous !== undefined && known < 2 ** MAX_CODE_BITS) {
      // The pixel it adds is the first of the code that follows, which may be itself.
      let first = code === known ? previous : code;
      while (first > end) {
        first = before[first] as number;
      }
      before[known] = previous;
      last[known] = last[first] as number;
      length[known] = (length[previous] as number) + 1;
      known += 1;
      if (known === 2 ** bits && bits < MAX_CODE_BITS) {
        bits += 1;
      }
    }
    // Backwards, as each code leads to the one before it.
    const size = length[code] as number;
    for (let i = size - 1, from = code; i >= 0; i -= 1, from = before[from] as number) {
      if (written + i < out.length) {
        out[written + i] = last[from] as number;
      }
    }
    written += size;
    previous = code;
  }
  return out;
}

/** Where each row of the file belongs. */
function rowOrder(height: number, interlaced: boolean): number[] {
  const rows = Array.from({ length: height }, (_value, y) => y);
  return interlaced
    ? [
        ...rows.filter((y) => y % 8 === 0),
        ...rows.filter((y) => y % 8 === 4),
        ...rows.filter((y) => y % 4 === 2),
        ...rows.filter((y) => y % 2 === 1),
      ]
    : rows;
}

/** A colour of the picture's table, and the first one for a number that the table does not have. */
function colorOf({ colors }: GifPicture, index: number): Color {
  const at = index * 3 < colors.length ? index * 3 : 0;
  return [colors[at] ?? 0, colors[at + 1] ?? 0, colors[at + 2] ?? 0, 255];
}

/** Call `draw` with the place in the screen's bytes of each pixel of a picture. */
function eachPixel({ left, top, width, height }: GifPicture, screen: Pixels, draw: (at: number, i: number) => void) {
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      draw(((top + y) * screen.width + left + x) * 4, y * width + x);
    }
  }
}

function fill(screen: Pixels, place: GifPicture, color: Color): void {
  eachPixel(place, screen, (at) => screen.data.set(color, at));
}

/** The part of the screen that a picture covers. */
function copyOf(screen: Pixels, place: GifPicture): Uint8Array {
  const copy = new Uint8Array(place.width * place.height * 4);
  eachPixel(place, screen, (at, i) => copy.set(screen.data.subarray(at, at + 4), i * 4));
  return copy;
}

async function drawOn(screen: Pixels, picture: GifPicture, pause: Pause): Promise<void> {
  const indexes = await decode(picture, pause);
  const { width, left, top, hidden } = picture;
  const palette = Array.from({ length: 256 }, (_value, index) => colorOf(picture, index));
  for (const [row, y] of rowOrder(picture.height, picture.interlaced).entries()) {
    await pause();
    for (let x = 0; x < width; x += 1) {
      const index = indexes[row * width + x] as number;
      if (index !== hidden) {
        screen.data.set(palette[index] as Color, ((top + y) * screen.width + left + x) * 4);
      }
    }
  }
}

/** The screen after each picture. It is the same one each time, and changes with the next. */
export async function* gifScreens({ width, height, background, pictures }: Gif, pause: Pause): AsyncGenerator<Pixels> {
  const screen: Pixels = { width, height, data: new Uint8Array(width * height * 4) };
  const [first] = pictures as [GifPicture];
  // A screen whose first picture hides nothing has no pixel without a colour.
  const isFull = first.hidden === undefined;
  if (isFull) {
    fill(screen, { ...first, left: 0, top: 0, width, height }, colorOf(first, 0));
  }
  for (const picture of pictures) {
    const { disposal, hidden } = picture;
    const keeps = disposal > DISPOSE_BACKGROUND && !(picture === first && isFull);
    const before = keeps ? copyOf(screen, picture) : undefined;
    await drawOn(screen, picture, pause);
    yield screen;
    if (before !== undefined) {
      eachPixel(picture, screen, (at, i) => screen.data.set(before.subarray(i * 4, i * 4 + 4), at));
    } else if (disposal === DISPOSE_BACKGROUND && (hidden === undefined || isFull)) {
      fill(screen, picture, colorOf(picture, hidden ?? background));
    } else if (disposal === DISPOSE_BACKGROUND) {
      fill(screen, picture, NOTHING);
    }
  }
}
