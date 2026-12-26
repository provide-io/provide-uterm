//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading a Windows bitmap (BMP).
 *
 * Port of Pillow's `BmpImagePlugin`, with what it reads and what it refuses.
 */

import type { Pause } from "./pauses.ts";
import type { Pixels } from "./resample.ts";

const FILE_HEADER = 14;
/** The header of OS/2, whose sizes are of two bytes. */
const CORE_HEADER = 12;
const HEADERS = [CORE_HEADER, 40, 52, 56, 64, 108, 124];
const DEPTHS = [1, 4, 8, 16, 24, 32];
/** Where a header says which bits of a pixel are its colours. After a short header it is what follows. */
const MASKS_AT = FILE_HEADER + 40;
const MAX_COLORS = 256;

/** How the pixels are written: one after the other, in runs, or by masks. */
const RAW = 0;
const RUNS_OF_8 = 1;
const RUNS_OF_4 = 2;
const MASKS = 3;

/** Write the pixel at `from` in the file as red, green, blue and opacity at `to`. */
type Paint = (file: Uint8Array, from: number, out: Uint8Array, to: number) => void;

/** For pixels that have a byte for each colour: at which place. */
const bytes =
  (red: number, green: number, blue: number, opacity?: number): Paint =>
  (file, from, out, to) => {
    out[to] = file[from + red] as number;
    out[to + 1] = file[from + green] as number;
    out[to + 2] = file[from + blue] as number;
    out[to + 3] = opacity === undefined ? 255 : (file[from + opacity] as number);
  };

/** For pixels of two bytes: five bits for blue, `greens` for green, and five for red. */
const sixteen =
  (greens: number): Paint =>
  (file, from, out, to) => {
    const value = (file[from] as number) + 256 * (file[from + 1] as number);
    const mostGreen = 2 ** greens - 1;
    out[to] = Math.trunc((((value >> (5 + greens)) & 31) * 255) / 31);
    out[to + 1] = Math.trunc((((value >> 5) & mostGreen) * 255) / mostGreen);
    out[to + 2] = Math.trunc(((value & 31) * 255) / 31);
    out[to + 3] = 255;
  };

/** What pixels are that say nothing of masks. */
const PLAIN: Readonly<Record<number, Paint>> = { 16: sixteen(5), 24: bytes(2, 1, 0), 32: bytes(2, 1, 0) };

/** Every arrangement of masks that is read: the bits of a pixel, and those of red, green, blue and opacity. */
const MASKED: Readonly<Record<string, Paint>> = {
  "16 f800 7e0 1f": sixteen(6),
  "16 7c00 3e0 1f": sixteen(5),
  "24 ff0000 ff00 ff": bytes(2, 1, 0),
  "32 ff0000 ff00 ff 0": bytes(2, 1, 0),
  "32 ff000000 ff0000 ff00 0": bytes(3, 2, 1),
  "32 ff000000 ff00 ff 0": bytes(3, 1, 0),
  "32 ff000000 ff0000 ff00 ff": bytes(3, 2, 1, 0),
  "32 ff ff00 ff0000 ff000000": bytes(0, 1, 2, 3),
  "32 ff0000 ff00 ff ff000000": bytes(2, 1, 0, 3),
  "32 ff000000 ff00 ff ff0000": bytes(3, 1, 0, 2),
  "32 0 0 0 0": bytes(2, 1, 0, 3),
};

/** A bitmap, not decoded yet. */
export interface Bitmap {
  width: number;
  height: number;
  bits: number;
  compression: number;
  /** Whether the first line of the file is the last of the picture. */
  bottomUp: boolean;
  /** How a pixel is read that is no number of a colour. */
  paint: Paint | undefined;
  /** Red, green, blue and opacity of each numbered colour. */
  palette: Uint8Array;
  file: Uint8Array;
  /** Where in the file the pixels are. */
  start: number;
}

const DAMAGED = "damaged BMP";
const TRUNCATED = "truncated BMP";

/** Whether these are the bytes of a bitmap. */
export function isBmp(data: Uint8Array): boolean {
  return data[0] === 0x42 && data[1] === 0x4d;
}

/** The colours of the table `raw`, in which each takes `step` bytes. One it does not have is black. */
function paletteOf(raw: Uint8Array, step: number): Uint8Array {
  const palette = new Uint8Array(256 * 4);
  for (let index = 0; index < 256; index += 1) {
    const [blue = 0, green = 0, red = 0] = raw.subarray(index * step, index * step + 3);
    palette.set([red, green, blue, 255], index * 4);
  }
  return palette;
}

/** How the pixels are read by the masks that the file has at their place. */
function paintByMasks(view: DataView, bits: number, count: number): Paint {
  const masks = [0, 0, 0, 0].map((none, index) => (index < count ? view.getUint32(MASKS_AT + 4 * index, true) : none));
  const names = masks.slice(0, bits === 32 ? 4 : 3).map((mask) => mask.toString(16));
  const paint = MASKED[[bits, ...names].join(" ")];
  if (paint === undefined) {
    throw new Error("a BMP with masks that are not read");
  }
  return paint;
}

/** What a file holds, without decoding its picture. */
export function readBmp(file: Uint8Array): Bitmap {
  const view = new DataView(file.buffer, file.byteOffset, file.byteLength);
  if (file.length < FILE_HEADER + CORE_HEADER) {
    throw new Error(DAMAGED);
  }
  const size = view.getUint32(FILE_HEADER, true);
  const isCore = size === CORE_HEADER;
  let at = FILE_HEADER + size;
  if (!HEADERS.includes(size) || file.length < at + (isCore ? 0 : 12)) {
    throw new Error(DAMAGED);
  }
  const long = (offset: number) => view.getUint32(FILE_HEADER + offset, true);
  const short = (offset: number) => view.getUint16(FILE_HEADER + offset, true);
  const [width, tall, bits, compression, said] = isCore
    ? ([short(4), short(6), short(10), RAW, 0] as const)
    : ([long(4), long(8), short(14), long(16), long(32)] as const);
  const colors = said || 2 ** bits;
  if (!DEPTHS.includes(bits) || compression > MASKS || (bits <= 8 && colors > MAX_COLORS)) {
    throw new Error(DAMAGED);
  }

  let paint = PLAIN[bits];
  if (compression === MASKS) {
    const count = size > 52 ? 4 : 3;
    paint = paintByMasks(view, bits, count);
    at = Math.max(at, MASKS_AT + 4 * count);
  }
  const step = isCore ? 3 : 4;
  const table = file.subarray(at, bits > 8 ? at : at + colors * step);
  const place = view.getUint32(10, true);
  // Some files say that the pixels begin where in truth the palette does, and some say nothing.
  const start = place === 0 || (bits <= 8 && place === FILE_HEADER + size) ? at + table.length : place;
  // A height below zero is one from the top down.
  const bottomUp = isCore || tall < 0xff000000;
  const height = bottomUp ? tall : 2 ** 32 - tall;
  return { width, height, bits, compression, bottomUp, paint, palette: paletteOf(table, step), file, start };
}

/** Undo the runs (RLE): the number of each pixel's colour, line by line as the file has them. */
async function unrun({ width, height, compression, file, start }: Bitmap, pause: Pause): Promise<Uint8Array> {
  const out = new Uint8Array(width * height);
  const isFour = compression === RUNS_OF_4;
  let [at, x, written] = [start, 0, 0];
  while (written < out.length) {
    await pause();
    if (at + 2 > file.length) {
      throw new Error(TRUNCATED);
    }
    const [count, value] = file.subarray(at, at + 2) as unknown as [number, number];
    at += 2;
    if (count > 0) {
      // What overruns the line is left out.
      const length = Math.max(0, Math.min(count, width - x));
      for (let i = 0; i < length; i += 1) {
        out[written + i] = isFour ? (i % 2 === 0 ? value >> 4 : value & 15) : value;
      }
      written += length;
      x += length;
    } else if (value === 0) {
      written = Math.ceil(written / width) * width;
      x = 0;
    } else if (value === 1) {
      throw new Error(TRUNCATED);
    } else if (value === 2) {
      if (at + 2 > file.length) {
        throw new Error(TRUNCATED);
      }
      const [right, up] = file.subarray(at, at + 2) as unknown as [number, number];
      at += 2;
      written += right + up * width;
      x = written % width;
    } else {
      const length = Math.min(out.length - written, value);
      const taken = isFour ? Math.ceil(length / 2) : length;
      if (at + taken > file.length) {
        throw new Error(TRUNCATED);
      }
      for (let i = 0; i < length; i += 1) {
        const pair = file[at + (i >> 1)] as number;
        out[written + i] = isFour ? (i % 2 === 0 ? pair >> 4 : pair & 15) : (file[at + i] as number);
      }
      at += taken;
      // The next one begins at an even place of the file.
      at += at % 2;
      written += length;
      x += value;
    }
  }
  return out;
}

/** The picture. */
export async function* bmpScreens(bitmap: Bitmap, pause: Pause): AsyncGenerator<Pixels> {
  const { width, height, bottomUp, paint, palette } = bitmap;
  let { bits, file, start } = bitmap;
  let step = Math.ceil((width * bits) / 32) * 4;
  if (bitmap.compression === RUNS_OF_8 || bitmap.compression === RUNS_OF_4) {
    if (bits > 8) {
      throw new Error(DAMAGED);
    }
    [file, start, bits, step] = [await unrun(bitmap, pause), 0, 8, width];
  }
  if (start + step * (height - 1) + Math.ceil((width * bits) / 8) > file.length) {
    throw new Error(TRUNCATED);
  }
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y += 1) {
    await pause();
    const line = start + step * (bottomUp ? height - 1 - y : y);
    for (let x = 0; x < width; x += 1) {
      const to = (y * width + x) * 4;
      if (paint !== undefined) {
        paint(file, line + x * (bits / 8), data, to);
      } else {
        const place = x * bits;
        const index = ((file[line + (place >> 3)] as number) >> (8 - bits - (place & 7))) & (2 ** bits - 1);
        data.set(palette.subarray(index * 4, index * 4 + 4), to);
      }
    }
  }
  yield { width, height, data };
}
