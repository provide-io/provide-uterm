//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading the pages of a TIFF.
 *
 * The kinds that scanners and picture programs write: grey, colours and a
 * palette, with and without opacity, of 1 to 16 bits, in strips or tiles, as
 * they are or packed by LZW, deflate or PackBits. What a page says of itself is
 * read first, and no more is unpacked than its size asks for. All of it comes
 * out as Pillow has it.
 */

import { sample, Unpacked } from "./packing.ts";
import type { Pause } from "./pauses.ts";
import type { Pixels } from "./resample.ts";

/** The numbers of what a page says of itself. */
const WIDTH = 256;
const HEIGHT = 257;
const DEPTHS = 258;
const COMPRESSION = 259;
const KIND = 262;
const FILL_ORDER = 266;
const STRIPS = 273;
const ORIENTATION = 274;
const CHANNELS = 277;
const ROWS_PER_STRIP = 278;
const STRIP_LENGTHS = 279;
const PLANES = 284;
const PREDICTOR = 317;
const COLORS = 320;
const TILE_WIDTH = 322;
const TILE_HEIGHT = 323;
const TILES = 324;
const TILE_LENGTHS = 325;
const EXTRAS = 338;
const FORMATS = 339;

/** The bytes of a number, by its type: one, two or four. No other has a meaning here. */
const SIZES: Readonly<Record<number, number>> = { 1: 1, 3: 2, 4: 4 };

const AS_IT_IS = 1;
const LZW = 5;
const DEFLATE = [8, 32946];
const PACK_BITS = 32773;
/** What is not read, by name: whoever has such a picture is to know why it is not drawn. */
const COMPRESSIONS_NOT_READ: Readonly<Record<number, string>> = {
  2: "fax compression",
  3: "fax compression",
  4: "fax compression",
  6: "JPEG in it",
  7: "JPEG in it",
};
const KINDS_NOT_READ: Readonly<Record<number, string>> = { 5: "CMYK colours", 6: "YCbCr colours", 8: "Lab colours" };

const WHITE_IS_ZERO = 0;
const RGB = 2;
const PALETTE = 3;

/** What a number besides the colours is: nothing known, or opacity by which they are multiplied, or are not. */
const NOTHING = 0;
const MULTIPLIED = 1;
const OPACITY = 2;

/** The most numbers of a pixel: three colours, and three others. */
const MOST_CHANNELS = 6;

const DAMAGED = "damaged TIFF";
const TRUNCATED = "truncated TIFF";

type Bytes = Uint8Array<ArrayBuffer>;

/** One page, not decoded yet. */
export interface TiffPage {
  /** How large it is once it is turned the right way. */
  width: number;
  height: number;
  /** How wide and high it is stored. */
  across: number;
  down: number;
  orientation: number;
  depth: number;
  channels: number;
  kind: number;
  /** What the first number after the colours is, if there is one. */
  extra: number | undefined;
  /** Red, green and blue of each numbered colour, all the red ones first. */
  colors: readonly number[];
  compression: number;
  differences: boolean;
  /** Whether the bits of a byte begin with the least one. */
  backwards: boolean;
  littleEndian: boolean;
  /** Whether each number of the pixels has parts of its own. */
  planes: boolean;
  /** Whether the parts are tiles, and not strips. */
  tiled: boolean;
  /** How large a part is. */
  partWidth: number;
  partHeight: number;
  /** Where each part begins in the file, and how many bytes it has. */
  places: readonly number[];
  lengths: readonly number[];
  /** What decoding it takes, in pixels of four bytes, and never less than it has: a tile may be larger than the page. */
  cost: number;
}

/** Whether these are the bytes of a TIFF. */
export function isTiff(data: Uint8Array): boolean {
  const start = String.fromCharCode(...data.subarray(0, 4));
  return start === "II*\0" || start === "MM\0*";
}

/** Reads what a file says of its pages, and no more in all than the file is large: pages may share what they say. */
class Fields {
  readonly #view: DataView;
  readonly #little: boolean;
  readonly #entries = new Map<number, number>();
  #left: number;

  constructor(view: DataView, little: boolean) {
    this.#view = view;
    this.#little = little;
    this.#left = view.byteLength;
  }

  /** Go to the page at `at`, and say where the next one is. */
  open(at: number): number {
    const count = this.#view.getUint16(at, this.#little);
    const end = at + 2 + 12 * count;
    this.#take(12 * count);
    this.#entries.clear();
    for (let entry = at + 2; entry < end; entry += 12) {
      this.#entries.set(this.#view.getUint16(entry, this.#little), entry);
    }
    return this.#view.getUint32(end, this.#little);
  }

  /** The numbers that the page has under `tag`. */
  read(tag: number): number[] | undefined {
    const entry = this.#entries.get(tag);
    if (entry === undefined) {
      return undefined;
    }
    const [view, little] = [this.#view, this.#little];
    const size = SIZES[view.getUint16(entry + 2, little)];
    const length = view.getUint32(entry + 4, little);
    if (size === undefined) {
      throw new Error(DAMAGED);
    }
    const isElsewhere = length * size > 4;
    this.#take(isElsewhere ? length * size : 0);
    const from = isElsewhere ? view.getUint32(entry + 8, little) : entry + 8;
    return Array.from({ length }, (_value, i) => {
      const place = from + i * size;
      if (size === 4) {
        return view.getUint32(place, little);
      }
      return size === 2 ? view.getUint16(place, little) : view.getUint8(place);
    });
  }

  #take(bytes: number): void {
    this.#left -= bytes;
    if (this.#left < 0) {
      throw new Error(DAMAGED);
    }
  }
}

function refuseUnread(kind: number, compression: number): void {
  const reason = COMPRESSIONS_NOT_READ[compression] ?? KINDS_NOT_READ[kind];
  if (reason !== undefined) {
    throw new Error(`a TIFF with ${reason} is not read`);
  }
  if (kind > PALETTE || ![AS_IT_IS, LZW, ...DEFLATE, PACK_BITS].includes(compression)) {
    throw new Error("a TIFF of this kind is not read");
  }
}

function pageOf(fields: Fields, littleEndian: boolean): TiffPage {
  const read = (tag: number) => fields.read(tag);
  const one = (tag: number, unsaid: number) => read(tag)?.[0] ?? unsaid;
  const [across, down] = [one(WIDTH, 0), one(HEIGHT, 0)];
  const [kind, compression] = [one(KIND, 0), one(COMPRESSION, AS_IT_IS)];
  refuseUnread(kind, compression);
  const channels = one(CHANNELS, 1);
  const depths = read(DEPTHS) ?? [1];
  const depth = depths[0] as number;
  const extras = read(EXTRAS) ?? [];
  const colorsOfPixel = kind === RGB ? 3 : 1;
  const isEven = depths.slice(0, channels).every((other) => other === depth) && (read(FORMATS) ?? [1])[0] === 1;
  const known = kind === RGB ? [8, 16] : kind === PALETTE ? [1, 2, 4, 8] : [1, 2, 4, 8, 16];
  // Opacity is sometimes there without a word on what it is.
  const isSaid = channels === colorsOfPixel + extras.length;
  const extra = isSaid ? extras[0] : kind === RGB && channels === 4 ? OPACITY : undefined;
  if (
    !(isEven && known.includes(depth) && channels <= MOST_CHANNELS) ||
    !(isSaid || extra !== undefined) ||
    (extra === MULTIPLIED && kind !== RGB)
  ) {
    throw new Error("a TIFF of this kind is not read");
  }

  const tiles = read(TILES);
  const partWidth = tiles === undefined ? across : one(TILE_WIDTH, 0);
  const partHeight = tiles === undefined ? Math.min(one(ROWS_PER_STRIP, down), down) : one(TILE_HEIGHT, 0);
  const planes = one(PLANES, 1) === 2;
  const count = Math.ceil(across / partWidth) * Math.ceil(down / partHeight);
  const places = tiles ?? read(STRIPS) ?? [];
  // Parts of no size are endlessly many, or no number at all.
  if (!(places.length >= count * (planes ? channels : 1))) {
    throw new Error(DAMAGED);
  }
  const orientation = one(ORIENTATION, 1);
  const isTurned = orientation >= 5 && orientation <= 8;
  return {
    ...{ width: isTurned ? down : across, height: isTurned ? across : down, across, down, orientation },
    ...{ depth, channels, kind, compression, littleEndian, partWidth, partHeight, places, planes },
    tiled: tiles !== undefined,
    lengths: read(tiles === undefined ? STRIP_LENGTHS : TILE_LENGTHS) ?? [],
    cost: count * partWidth * partHeight * Math.max(1, (channels * depth) / 32),
    extra,
    colors: read(COLORS) ?? [],
    differences: one(PREDICTOR, 1) === 2 && (compression === LZW || DEFLATE.includes(compression)),
    backwards: one(FILL_ORDER, 1) === 2,
  };
}

/**
 * What the pages of a file say of themselves, without decoding any.
 *
 * @param most The most pages to look for: there is one more in what comes back when it has more.
 */
export function readTiff(data: Bytes, most: number): TiffPage[] {
  const little = data[0] === 0x49;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const fields = new Fields(view, little);
  const pages = new Map<number, TiffPage>();
  try {
    // A page that comes a second time is the end, too.
    for (let at = view.getUint32(4, little); at !== 0 && !pages.has(at) && pages.size <= most; ) {
      const next = fields.open(at);
      pages.set(at, pageOf(fields, little));
      at = next;
    }
  } catch (error) {
    // Past the end of the file there is nothing to read.
    throw error instanceof RangeError ? new Error(DAMAGED) : error;
  }
  return [...pages.values()];
}

/** How many pieces are unpacked before others get their turn. */
const PIECES = 4096;

/** Undo PackBits, up to `length` bytes. */
async function unpackBits(packed: Uint8Array, length: number, pause: Pause): Promise<Uint8Array> {
  const out = new Uint8Array(length);
  let [at, written] = [0, 0];
  for (let piece = 1; written < length; piece += 1) {
    if (piece % PIECES === 0) {
      await pause();
    }
    const head = packed[at];
    if (head === undefined) {
      throw new Error(TRUNCATED);
    }
    at += 1;
    if (head < 128) {
      const some = packed.subarray(at, at + Math.min(head + 1, length - written));
      out.set(some, written);
      written += some.length;
      at += head + 1;
    } else if (head > 128) {
      const same = packed[at];
      if (same === undefined) {
        throw new Error(TRUNCATED);
      }
      const end = written + 257 - head;
      out.fill(same, written, end);
      written = end;
      at += 1;
    }
  }
  return out;
}

const LZW_CLEAR = 256;
const LZW_END = 257;
const LZW_MAX_BITS = 12;

/** Undo LZW, up to `length` bytes. Its codes begin with the greatest bit, and grow one code early. */
async function unpackLzw(packed: Uint8Array, length: number, pause: Pause): Promise<Uint8Array> {
  const out = new Uint8Array(length);
  // What each code stands for is a piece of what was written.
  const starts = new Uint32Array(2 ** LZW_MAX_BITS);
  const lengths = new Uint32Array(2 ** LZW_MAX_BITS);
  let [known, bits, held, holding, at, written] = [LZW_END + 1, 9, 0, 0, 0, 0];
  /** The piece before this one. */
  let previous: { start: number; length: number } | undefined;
  for (let codes = 1; written < length; codes += 1) {
    if (codes % PIECES === 0) {
      await pause();
    }
    while (holding < bits) {
      const next = packed[at];
      if (next === undefined) {
        throw new Error(TRUNCATED);
      }
      held = ((held << 8) | next) & 0xffffff;
      holding += 8;
      at += 1;
    }
    holding -= bits;
    const code = (held >> holding) & (2 ** bits - 1);
    if (code === LZW_CLEAR) {
      [known, bits, previous] = [LZW_END + 1, 9, undefined];
      continue;
    }
    if (code === LZW_END) {
      throw new Error(TRUNCATED);
    }
    const piece = { start: written, length: 1 };
    if (code < LZW_CLEAR) {
      out[written] = code;
    } else {
      // The newest code stands for the piece before this one and its own first byte.
      const isNewest = code === known;
      if (previous === undefined || code > known) {
        throw new Error(DAMAGED);
      }
      const from = isNewest ? previous.start : (starts[code] as number);
      piece.length = isNewest ? previous.length + 1 : (lengths[code] as number);
      for (let i = 0; i < piece.length; i += 1) {
        out[written + i] = out[from + i] as number;
      }
    }
    if (previous !== undefined) {
      starts[known] = previous.start;
      lengths[known] = previous.length + 1;
      known += 1;
      bits = known >= 2 ** bits - 1 && bits < LZW_MAX_BITS ? bits + 1 : bits;
    }
    written += piece.length;
    previous = piece;
  }
  return out;
}

/** The bits of a byte the other way round. */
const TURNED = Uint8Array.from({ length: 256 }, (_value, byte) =>
  [0, 1, 2, 3, 4, 5, 6, 7].reduce((turned, bit) => turned | (((byte >> bit) & 1) << (7 - bit)), 0),
);

/** The `length` bytes that `part` holds. */
async function unpack(page: TiffPage, part: Bytes, length: number, pause: Pause): Promise<Uint8Array> {
  const packed = page.backwards ? part.map((byte) => TURNED[byte] as number) : part;
  if (page.compression === LZW) {
    return unpackLzw(packed, length, pause);
  }
  if (page.compression === PACK_BITS) {
    return unpackBits(packed, length, pause);
  }
  if (page.compression === AS_IT_IS) {
    if (packed.length < length) {
      throw new Error(TRUNCATED);
    }
    return packed.slice(0, length);
  }
  const unpacked = new Unpacked([packed], TRUNCATED);
  try {
    return await unpacked.take(length);
  } finally {
    unpacked.end();
  }
}

/** Turn numbers of two bytes the way {@link sample} reads them, and what is written as differences into sums. */
function restore(row: Uint8Array, { depth, littleEndian, differences }: TiffPage, step: number): void {
  const isWide = depth === 16;
  if (isWide && littleEndian) {
    for (let i = row.length - 2; i >= 0; i -= 2) {
      [row[i], row[i + 1]] = [row[i + 1] as number, row[i] as number];
    }
  }
  if (!differences) {
    return;
  }
  if (depth < 8) {
    throw new Error("a TIFF of this kind is not read");
  }
  const count = isWide ? row.length >> 1 : row.length;
  for (let i = step; i < count; i += 1) {
    const sum = sample(row, i, depth) + sample(row, i - step, depth);
    if (isWide) {
      row[i * 2] = sum >> 8;
      row[i * 2 + 1] = sum;
    } else {
      row[i] = sum;
    }
  }
}

/** Writes the colour of a pixel at `to`, whose first number is number `first` of a row of each plane. */
type Paint = (rows: readonly Uint8Array[], first: number, out: Uint8Array, to: number) => void;

function painter(page: TiffPage): Paint {
  const { depth, kind, extra, colors, planes } = page;
  const most = 2 ** depth - 1;
  const at = (rows: readonly Uint8Array[], first: number, channel: number) =>
    planes ? sample(rows[channel] as Uint8Array, first, depth) : sample(rows[0] as Uint8Array, first + channel, depth);
  const eight = (value: number) => (depth === 16 ? value >> 8 : (value * 255) / most);
  const count = kind === RGB ? 3 : 1;
  return (rows, first, out, to) => {
    const value = at(rows, first, 0);
    if (kind === PALETTE) {
      const size = 2 ** depth;
      out[to] = (colors[value] ?? 0) >> 8;
      out[to + 1] = (colors[value + size] ?? 0) >> 8;
      out[to + 2] = (colors[value + 2 * size] ?? 0) >> 8;
    } else if (kind === RGB) {
      out[to] = eight(value);
      out[to + 1] = eight(at(rows, first, 1));
      out[to + 2] = eight(at(rows, first, 2));
    } else {
      out.fill(eight(kind === WHITE_IS_ZERO ? most - value : value), to, to + 3);
    }
    const opacity = extra === undefined || extra === NOTHING ? 255 : eight(at(rows, first, count));
    out[to + 3] = opacity;
    if (extra === MULTIPLIED && opacity !== 0) {
      for (let i = to; i < to + 3; i += 1) {
        out[i] = Math.min(255, Math.trunc((255 * (out[i] as number)) / opacity));
      }
    }
  };
}

/** Where the pixel that is stored at `x` and `y` is seen, as its number in the page. */
function seenAt({ orientation, width, across, down }: TiffPage, x: number, y: number): number {
  const [right, bottom] = [across - 1 - x, down - 1 - y];
  switch (orientation) {
    case 2:
      return y * width + right;
    case 3:
      return bottom * width + right;
    case 4:
      return bottom * width + x;
    case 5:
      return x * width + y;
    case 6:
      return x * width + bottom;
    case 7:
      return right * width + bottom;
    case 8:
      return right * width + y;
    default:
      return y * width + x;
  }
}

async function decode(file: Bytes, page: TiffPage, pause: Pause): Promise<Pixels> {
  const { width, height, across, down, depth, channels, planes, partWidth, partHeight } = page;
  const [columns, lines] = [Math.ceil(across / partWidth), Math.ceil(down / partHeight)];
  const step = planes ? 1 : channels;
  const layers = planes ? channels : 1;
  const rowLength = Math.ceil((partWidth * step * depth) / 8);
  const data = new Uint8Array(width * height * 4);
  const paint = painter(page);
  for (let part = 0; part < columns * lines; part += 1) {
    const [left, top] = [(part % columns) * partWidth, Math.floor(part / columns) * partHeight];
    // The last strip has only the rows that are left. A tile that is packed is always whole.
    const isWhole = page.tiled && page.compression !== AS_IT_IS;
    const rows = isWhole ? partHeight : Math.min(partHeight, down - top);
    const unpacked: Uint8Array[] = [];
    for (let layer = 0; layer < layers; layer += 1) {
      const number = layer * columns * lines + part;
      const start = page.places[number] as number;
      // What is not packed is as long as it has to be, whatever is said of it.
      const length = page.compression === AS_IT_IS ? rowLength * rows : page.lengths[number];
      const packed = file.subarray(start, start + (length ?? file.length));
      unpacked.push(await unpack(page, packed, rowLength * rows, pause));
    }
    for (let y = top; y < Math.min(top + rows, down); y += 1) {
      await pause();
      const start = (y - top) * rowLength;
      const row = unpacked.map((layer) => layer.subarray(start, start + rowLength));
      for (const one of row) {
        restore(one, page, step);
      }
      for (let x = left; x < Math.min(left + partWidth, across); x += 1) {
        paint(row, (x - left) * step, data, seenAt(page, x, y) * 4);
      }
    }
  }
  return { width, height, data };
}

/** Each page. */
export async function* tiffScreens(file: Bytes, pages: readonly TiffPage[], pause: Pause): AsyncGenerator<Pixels> {
  for (const page of pages) {
    yield await decode(file, page, pause);
  }
}
