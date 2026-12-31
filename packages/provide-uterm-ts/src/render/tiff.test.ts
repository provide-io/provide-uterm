//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
import { imageToAnsiFrames } from "./index.ts";
import * as packing from "./packing.ts";
import { MAX_FRAMES } from "./picture.ts";
import { readTiff, type TiffPage, tiffScreens } from "./tiff.ts";

const { width, height, rows } = loadGolden<{
  width: number;
  height: number;
  rows: { name: string; data: string; drawn: string[] | null }[];
}>("tiffs_golden.json");

/** What the reference reads and this port does not, and what it says of it. */
const NOT_READ: Readonly<Record<string, string>> = {
  CMYK: "a TIFF with CMYK colours is not read",
  "saved, CMYK, raw": "a TIFF with CMYK colours is not read",
  "saved, CMYK, tiff_lzw": "a TIFF with CMYK colours is not read",
  "saved, CMYK, tiff_adobe_deflate": "a TIFF with CMYK colours is not read",
  "saved, CMYK, packbits": "a TIFF with CMYK colours is not read",
  YCbCr: "a TIFF with YCbCr colours is not read",
  Lab: "a TIFF with Lab colours is not read",
  "a fax": "a TIFF with fax compression is not read",
  "a JPEG within": "a TIFF with JPEG in it is not read",
};

const drawn = async (data: Uint8Array) =>
  (await imageToAnsiFrames(data, { cols: width, rows: height / 2, mode: "truecolor" })).frames;
const file = (name: string) =>
  new Uint8Array(Buffer.from(must(rows.find((row) => row.name === name)?.data, name), "base64"));

const BYTE = 1;
const SHORT = 3;
const LONG = 4;
type Tags = Readonly<Record<number, readonly [type: number, ...values: number[]]>>;

/** A file with one page of these tags, whose strips are at the end. A tag 0 stands for where they begin. */
function page(tags: Tags, strips: readonly number[] = [], next = 0): Uint8Array {
  const entries = Object.entries(tags).map(([tag, [type, ...values]]) => ({ tag: Number(tag), type, values }));
  const far = entries.filter(({ type, values }) => values.length * (type === LONG ? 4 : 2) > 4);
  const start = 8 + 2 + 12 * entries.length + 4;
  const size = far.reduce((sum, { type, values }) => sum + values.length * (type === LONG ? 4 : 2), 0);
  const data = new Uint8Array(start + size + strips.length);
  const view = new DataView(data.buffer);
  data.set([0x49, 0x49, 42, 0, 8]);
  view.setUint16(8, entries.length, true);
  let free = start;
  for (const [i, { tag, type, values }] of entries.entries()) {
    const at = 10 + 12 * i;
    view.setUint16(at, tag, true);
    view.setUint16(at + 2, type, true);
    view.setUint32(at + 4, values.length, true);
    const bytes = type === LONG ? 4 : 2;
    const from = values.length * bytes > 4 ? free : at + 8;
    if (from === free) {
      view.setUint32(at + 8, free, true);
      free += values.length * bytes;
    }
    for (const [n, value] of values.entries()) {
      if (type === LONG) {
        // Strips are counted from where the first of them is.
        view.setUint32(from + n * 4, tag === 273 || tag === 324 ? value + start + size : value, true);
      } else {
        view.setUint16(from + n * 2, value, true);
      }
    }
  }
  view.setUint32(start - 4, next, true);
  data.set(strips, start + size);
  return data;
}

/** The same file with one more page: another file of one, laid behind it. */
function followed(first: Uint8Array, second: Uint8Array, at = first.length): Uint8Array {
  const data = new Uint8Array(at + second.length);
  data.set(first);
  data.set(second, at);
  const view = new DataView(data.buffer);
  const endOf = (begin: number) => begin + 2 + 12 * view.getUint16(begin, true);
  let last = 8;
  while (view.getUint32(endOf(last), true) !== 0) {
    last = view.getUint32(endOf(last), true);
  }
  view.setUint32(endOf(last), at + 8, true);
  for (let entry = at + 10; entry < endOf(at + 8); entry += 12) {
    const isFar = view.getUint32(entry + 4, true) * (view.getUint16(entry + 2, true) === LONG ? 4 : 2) > 4;
    if (isFar || view.getUint16(entry, true) === 273) {
      view.setUint32(entry + 8, view.getUint32(entry + 8, true) + at, true);
    }
  }
  return data;
}

/** A page of grey pixels with a byte each, in one strip. */
const GREY: Tags = {
  256: [SHORT, 2],
  257: [SHORT, 2],
  258: [SHORT, 8],
  262: [SHORT, 1],
  273: [LONG, 0],
  278: [SHORT, 2],
  279: [LONG, 4],
};
/** Three numbers for a pixel, each in a strip of its own. */
const PLANES = { 262: [SHORT, 2], 277: [SHORT, 3], 284: [SHORT, 2] } as const;
const pixels = async (data: Uint8Array) => {
  const own = data as Uint8Array<ArrayBuffer>;
  const out: number[][] = [];
  for await (const screen of tiffScreens(own, readTiff(own, MAX_FRAMES), () => undefined)) {
    out.push([...screen.data]);
  }
  return out;
};
const grey = (...values: number[]) => values.flatMap((value) => [value, value, value, 255]);

describe("a TIFF", () => {
  it.each(rows.filter((row) => row.drawn !== null && !(row.name in NOT_READ)))(
    "is drawn as the reference draws it: $name",
    async (row) => {
      expect(await drawn(Buffer.from(row.data, "base64"))).toEqual(row.drawn);
    },
  );

  it.each(rows.filter((row) => row.drawn === null))("is refused as the reference refuses it: $name", async (row) => {
    await expect(drawn(Buffer.from(row.data, "base64"))).rejects.toThrow(
      /^((damaged|truncated) TIFF|a TIFF of this kind is not read|there is nothing in it)$/,
    );
  });

  it.each(Object.entries(NOT_READ))("of a kind that is not read is refused by name: %s", async (name, said) => {
    await expect(drawn(file(name))).rejects.toThrow(said);
  });

  it("restores 16-bit horizontal differences without sampling beyond the row", async () => {
    const name = "strips of 4, packed by 5, 16 bits, <, differences";
    const reads = vi.spyOn(packing, "sample");
    try {
      expect(await drawn(file(name))).toEqual(rows.find((row) => row.name === name)?.drawn);
      expect(reads).toHaveBeenCalled();
      for (const [row, index, depth] of reads.mock.calls) {
        expect((index + 1) * depth).toBeLessThanOrEqual(row.byteLength * 8);
      }
    } finally {
      reads.mockRestore();
    }
  });
});

describe("grey of 16 bits", () => {
  it.each([
    ["black is zero", 1, [0x12, 0x34, 0xab, 0xff]],
    ["white is zero", 0, [0xed, 0xcb, 0x54, 0x00]],
  ] as const)("is drawn by its upper byte: %s", async (_name, kind, expected) => {
    const strips = [0x01, 0x12, 0x02, 0x34, 0x03, 0xab, 0xff, 0xff];
    const tags = { ...GREY, 258: [SHORT, 16], 262: [SHORT, kind], 279: [LONG, 8] } as const;
    expect(await pixels(page(tags, strips))).toEqual([grey(...expected)]);
  });
});

it("planes of 16 bits are read alike whether they are packed or not", async () => {
  expect(await drawn(file("planes, packed by 5, 16 bits, <"))).toEqual(
    await drawn(file("strips of 4, packed by 1, 16 bits, <")),
  );
  const tags = { ...GREY, 258: [SHORT, 16, 16, 16], 262: [SHORT, 2], 273: [LONG, 0, 8, 16], 277: [SHORT, 3] } as const;
  const strips = [1, 2, 3].flatMap((plane) => [0, 16 * plane, 0, plane, 0, 0, 0, 255]);
  expect(await pixels(page({ ...tags, 279: [LONG, 8, 8, 8], 284: [SHORT, 2] }, strips))).toEqual([
    [16, 32, 48, 255, 1, 2, 3, 255, 0, 0, 0, 255, 255, 255, 255, 255],
  ]);
});

describe("what a page says of itself", () => {
  const refused = (tags: Tags, strips = [1, 2, 3, 4]) => pixels(page(tags, strips));

  it("is taken from the first of several values", async () => {
    expect(await refused(GREY)).toEqual([grey(1, 2, 3, 4)]);
  });

  it.each<[string, Tags, string]>([
    ["strips without a row", { ...GREY, 278: [SHORT, 0] }, "damaged TIFF"],
    ["a strip too few", { ...GREY, 278: [SHORT, 1] }, "damaged TIFF"],
    ["tiles without a width", { ...GREY, 323: [SHORT, 2], 324: [LONG, 0], 325: [LONG, 4] }, "damaged TIFF"],
    ["tiles without a height", { ...GREY, 322: [SHORT, 2], 324: [LONG, 0], 325: [LONG, 4] }, "damaged TIFF"],
    ["a strip too few for its planes", { ...GREY, 258: [SHORT, 8, 8, 8], ...PLANES }, "damaged TIFF"],
    ["numbers of different sizes", { ...GREY, 258: [SHORT, 8, 8, 4], ...PLANES }, "a TIFF of this kind is not read"],
    ["four numbers of a grey pixel, unsaid", { ...GREY, 277: [SHORT, 4] }, "a TIFF of this kind is not read"],
    ["no width", { ...GREY, 256: [SHORT, 0] }, "damaged TIFF"],
    ["no strips", { 256: [SHORT, 2], 257: [SHORT, 2], 258: [SHORT, 8], 262: [SHORT, 1] }, "damaged TIFF"],
    ["a width of an unknown type", { ...GREY, 256: [12, 2] }, "damaged TIFF"],
    ["a strip past the end", { ...GREY, 273: [LONG, 1] }, "truncated TIFF"],
    ["a compression that nobody knows", { ...GREY, 259: [SHORT, 9] }, "a TIFF of this kind is not read"],
    ["seven numbers for a pixel", { ...GREY, 277: [SHORT, 7], 338: [SHORT, 0, 0, 0, 0, 0, 0] }, "of this kind"],
    [
      "differences of less than a byte",
      { ...GREY, 258: [SHORT, 4], 259: [SHORT, 5], 317: [SHORT, 2] },
      "a TIFF of this kind is not read",
    ],
  ])("is refused with %s", async (_name, tags, said) => {
    await expect(refused(tags, [0x80, 0, 0, 0, 0, 0, 0, 0].slice(0, tags[259]?.[1] === 5 ? 8 : 4))).rejects.toThrow(
      said,
    );
  });

  it("has a size for each number of a pixel, and what is said beyond them counts for nothing", async () => {
    expect(await refused({ ...GREY, 258: [SHORT, 8, 1] })).toEqual([grey(1, 2, 3, 4)]);
  });

  it("is what it is without a word on it", () => {
    const { 259: _a, 317: _b, ...tags } = { ...GREY, 259: [SHORT, 1], 317: [SHORT, 1] } as Tags;
    const [read] = readTiff(page(tags, [1, 2, 3, 4]) as Uint8Array<ArrayBuffer>, 1);
    expect(read).toMatchObject({ colors: [], lengths: [4], orientation: 1, extra: undefined, differences: false });
    const tile = { ...GREY, 279: [LONG, 9], 322: [SHORT, 2], 323: [SHORT, 2], 324: [LONG, 0], 325: [LONG, 4] } as const;
    const [tiled] = readTiff(page(tile, [1, 2, 3, 4]) as Uint8Array<ArrayBuffer>, 1);
    expect(tiled?.lengths).toEqual([4]);
  });

  it("is differences only when it is packed", async () => {
    expect(await refused({ ...GREY, 317: [SHORT, 2] })).toEqual([grey(1, 2, 3, 4)]);
    const packed = { ...GREY, 259: [SHORT, 32773], 279: [LONG, 5], 317: [SHORT, 2] } as const;
    expect(await refused(packed, [3, 1, 2, 3, 4])).toEqual([grey(1, 2, 3, 4)]);
  });

  it("is only of its own page", async () => {
    const turned = page({ ...GREY, 274: [SHORT, 3] }, [1, 2, 3, 4]);
    expect(await pixels(followed(turned, page(GREY, [1, 2, 3, 4])))).toEqual([grey(4, 3, 2, 1), grey(1, 2, 3, 4)]);
    // Where the next page is stands behind what is said of this one, and might be taken for a width.
    const far = followed(page(GREY, [1, 2, 3, 4]), page(GREY, [1, 2, 3, 4]), 248);
    expect(await pixels(far)).toEqual([grey(1, 2, 3, 4), grey(1, 2, 3, 4)]);
  });

  it("may be of numbers that two pages share", async () => {
    const wide = { ...GREY, 256: [SHORT, 1], 257: [SHORT, 1], 258: [SHORT, 16], 279: [LONG, 2] } as const;
    const first = page(wide, [0, 9]);
    const both = followed(first, page(wide));
    const strips = 10 + 12 * Object.keys(wide).indexOf("273") + 8;
    both.set(first.subarray(strips, strips + 4), first.length + strips);
    expect(await pixels(both)).toEqual([grey(9), grey(9)]);
  });

  it("may be in single bytes", async () => {
    // A number of one byte is the first of the four that there is room for.
    expect(await refused({ ...GREY, 257: [BYTE, 2 + 9 * 256] })).toEqual([grey(1, 2, 3, 4)]);
  });

  it("has black for a colour that the palette lacks", async () => {
    const tags = { ...GREY, 262: [SHORT, 3], 320: [SHORT, 0x1200, 0x3400] } as const;
    expect(await refused(tags, [0, 1, 2, 255])).toEqual([
      [0x12, 0, 0, 255, 0x34, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255],
    ]);
  });

  it("has colours that are multiplied by their opacity, and keeps those of a pixel that is not seen", async () => {
    const tags = {
      ...GREY,
      258: [SHORT, 8, 8, 8, 8],
      262: [SHORT, 2],
      277: [SHORT, 4],
      279: [LONG, 16],
      338: [SHORT, 1],
    } as const;
    const strips = [10, 20, 30, 0, 10, 20, 30, 255, 10, 20, 30, 100, 10, 200, 30, 100];
    expect(await refused(tags, strips)).toEqual([[10, 20, 30, 0, 10, 20, 30, 255, 25, 51, 76, 100, 25, 255, 76, 100]]);
  });

  it("may leave out how long the strips are", async () => {
    const { 279: _lengths, ...tags } = GREY;
    // PackBits: four single bytes.
    expect(await refused({ ...tags, 259: [SHORT, 32773] }, [3, 9, 8, 7, 6])).toEqual([grey(9, 8, 7, 6)]);
  });

  it("is read only as far as the file is large, however often pages share it", () => {
    const shared = page({ ...GREY, 320: [SHORT, ...Array.from({ length: 200 }, (_value, i) => i)] }, [1, 2, 3, 4]);
    // The same numbers under other tags would take more than there is.
    expect(readTiff(shared as Uint8Array<ArrayBuffer>, MAX_FRAMES)).toHaveLength(1);
    const view = new DataView(shared.buffer);
    const entry = 10 + 12 * Object.keys(GREY).length;
    view.setUint32(entry + 4, shared.length / 2, true);
    expect(() => readTiff(shared as Uint8Array<ArrayBuffer>, MAX_FRAMES)).toThrow("damaged TIFF");
  });

  it.each([
    ["bytes", BYTE, 1],
    ["numbers of two bytes", SHORT, 2],
  ] as const)("takes no more than the file has: %s", (_name, type, size) => {
    const tags = { ...GREY, 320: [type, 0] } as const;
    const file = page(tags, [1, 2, 3, 4]) as Uint8Array<ArrayBuffer>;
    const view = new DataView(file.buffer);
    const entry = 10 + 12 * Object.keys(GREY).length;
    // They may be anywhere, also where something else is.
    const left = (file.length - 12 * Object.keys(tags).length) / size;
    view.setUint32(entry + 8, 0, true);
    view.setUint32(entry + 4, left, true);
    expect(readTiff(file, 1)[0]?.colors).toHaveLength(left);
    view.setUint32(entry + 4, left + 1, true);
    expect(() => readTiff(file, 1)).toThrow("damaged TIFF");
  });

  it("ends where a page comes a second time", () => {
    const again = page(GREY, [1, 2, 3, 4], 8) as Uint8Array<ArrayBuffer>;
    expect(readTiff(again, MAX_FRAMES)).toHaveLength(1);
  });

  it("is looked for in one page more than there may be, and in no other", () => {
    const three = file("three pages") as Uint8Array<ArrayBuffer>;
    expect([0, 1, 2, 3].map((most) => readTiff(three, most).length)).toEqual([1, 2, 3, 3]);
  });
});

describe("what a page takes", () => {
  const cost = (tags: Tags) =>
    (readTiff(page(tags, [1, 2, 3, 4]) as Uint8Array<ArrayBuffer>, MAX_FRAMES)[0] as TiffPage).cost;

  it("is its pixels, those of a tile, and more when they are large", () => {
    expect(cost(GREY)).toBe(4);
    expect(cost({ ...GREY, 322: [SHORT, 16], 323: [SHORT, 32], 324: [LONG, 0], 325: [LONG, 4] })).toBe(512);
    const six = {
      258: [SHORT, 16, 16, 16, 16, 16, 16],
      262: [SHORT, 2],
      277: [SHORT, 6],
      338: [SHORT, 0, 0, 0],
    } as const;
    expect(cost({ ...GREY, ...six })).toBe(12);
  });

  it.each<[string, Tags]>([
    ["a page", { ...GREY, 256: [LONG, 2 ** 14], 257: [LONG, 2 ** 12 + 1], 278: [LONG, 2 ** 13] }],
    ["a tile", { ...GREY, 322: [LONG, 2 ** 26 + 1], 323: [LONG, 1], 324: [LONG, 0, 1], 325: [LONG, 4, 4] }],
  ])("is refused before it is decoded when it is too much: %s", async (_name, tags) => {
    await expect(drawn(page(tags, [1, 2, 3, 4]))).rejects.toThrow("image is too large");
  });
});

describe("a page in tiles", () => {
  it("of several planes has all tiles of the first one before those of the next", async () => {
    const tags = {
      ...GREY,
      ...PLANES,
      257: [SHORT, 1],
      258: [SHORT, 8, 8, 8],
      322: [SHORT, 1],
      323: [SHORT, 1],
    } as const;
    const tiles = { 324: [LONG, 0, 1, 2, 3, 4, 5], 325: [LONG, 1, 1, 1, 1, 1, 1] } as const;
    expect(await pixels(page({ ...tags, ...tiles }, [1, 2, 3, 4, 5, 6]))).toEqual([[1, 3, 5, 255, 2, 4, 6, 255]]);
  });

  it("may be turned, though a tile is higher than the page", async () => {
    const tile = { 322: [SHORT, 2], 323: [SHORT, 3], 324: [LONG, 0], 325: [LONG, 6] } as const;
    const tags = { ...GREY, ...tile, 274: [SHORT, 5] } as const;
    expect(await pixels(page(tags, [1, 2, 3, 4, 5, 6]))).toEqual([grey(1, 3, 2, 4)]);
  });
});

describe("a tile that ends early", () => {
  it.each([2, 3])("is read as far as it is seen, unless it is packed: %i pixels wide", async (across) => {
    const tags = { ...GREY, 322: [SHORT, across], 323: [SHORT, 3], 324: [LONG, 0] } as const;
    const seen = Array.from({ length: across * 2 }, (_value, i) => i + 1);
    const expected = [grey(1, 2, across + 1, across + 2)];
    expect(await pixels(page(tags, seen))).toEqual(expected);
    await expect(pixels(page(tags, seen.slice(1)))).rejects.toThrow("truncated TIFF");
    const packed = (bytes: number[]) =>
      page({ ...tags, 259: [SHORT, 32773], 325: [LONG, bytes.length + 1] }, [bytes.length - 1, ...bytes]);
    expect(await pixels(packed([...seen, ...seen.slice(0, across)]))).toEqual(expected);
    await expect(pixels(packed(seen))).rejects.toThrow("truncated TIFF");
  });
});

describe("the pages of a TIFF", () => {
  const drawn = (data: Uint8Array) =>
    imageToAnsiFrames(data, { cols: 1, rows: 1, mode: "16" }).then(
      () => "drawn",
      (error: Error) => error.message,
    );
  const LARGE = { ...GREY, 256: [LONG, 2 ** 13], 257: [LONG, 2 ** 13], 278: [LONG, 2 ** 13] } as const;
  const pages = (...all: Tags[]) =>
    all.map((tags) => page(tags, [1, 2, 3, 4])).reduce((file, one) => followed(file, one));

  it("may each be as large as one is, and four of them so large", async () => {
    // Then it is decoded, and there is less in it than it says.
    expect(await drawn(pages(LARGE))).toBe("truncated TIFF");
    expect(await drawn(pages(GREY, { ...LARGE, 256: [LONG, 2 ** 13 + 1] }))).toBe("image is too large");
    expect(await drawn(pages(LARGE, LARGE, LARGE, LARGE))).toBe("truncated TIFF");
    expect(await drawn(pages(LARGE, LARGE, LARGE, LARGE, GREY))).toBe("image is too large");
  });
});

describe("what is packed", () => {
  /** A page of 100 x 100 bytes, all of them the same. */
  const tags = { ...GREY, 256: [SHORT, 100], 257: [SHORT, 100], 278: [SHORT, 100] } as const;
  const unpacked = async (compression: number, packed: readonly number[]) => {
    let pauses = 0;
    const own = page({ ...tags, 259: [SHORT, compression], 279: [LONG, packed.length] }, packed);
    const file = own as Uint8Array<ArrayBuffer>;
    for await (const { data } of tiffScreens(file, readTiff(file, 1), () => {
      pauses += 1;
      return undefined;
    })) {
      expect(data.every((value, i) => value === (i % 4 === 3 ? 255 : 7))).toBe(true);
    }
    // One for each row is not of the unpacking.
    return pauses - 100;
  };

  it("lets others in between every 4096 pieces", async () => {
    // PackBits, a byte at a time; and LZW, whose codes for single bytes are cleared before they get longer.
    expect(await unpacked(32773, Array.from({ length: 10_000 }, () => [0, 7]).flat())).toBe(2);
    const codes = Array.from({ length: 10_000 }, (_value, i) => (i % 200 === 0 ? [256, 7] : [7])).flat();
    const bits = codes.map((code) => code.toString(2).padStart(9, "0")).join("");
    const bytes = Array.from({ length: Math.ceil(bits.length / 8) }, (_value, i) =>
      Number.parseInt(bits.slice(i * 8, i * 8 + 8).padEnd(8, "0"), 2),
    );
    expect(await unpacked(5, bytes)).toBe(2);
  });

  it("is let go of when it was unpacked, or could not be", async () => {
    const cancel = vi.spyOn(ReadableStreamDefaultReader.prototype, "cancel");
    await expect(unpacked(8, [1, 2, 3])).rejects.toThrow("truncated TIFF");
    expect(cancel).toHaveBeenCalledOnce();
    cancel.mockRestore();
  });

  /** Codes of LZW, each as long as it is at its place. */
  const lzw = (...codes: number[]): number[] => {
    let [bits, known, size] = ["", 257, 9];
    for (const code of codes) {
      bits += code.toString(2).padStart(size, "0");
      [known, size] = code === 256 ? [257, 9] : [known + 1, size];
      size = known >= 2 ** size - 1 && size < 12 ? size + 1 : size;
    }
    return (bits.match(/.{1,8}/g) ?? []).map((byte) => Number.parseInt(byte.padEnd(8, "0"), 2));
  };
  const row = (compression: number, size: number, packed: readonly number[]) =>
    pixels(
      page(
        {
          ...{ ...GREY, 256: [SHORT, size], 257: [SHORT, 1], 259: [SHORT, compression], 278: [SHORT, 1] },
          279: [LONG, packed.length],
        },
        packed,
      ),
    );

  it("is as much as is asked for, though there is more in it", async () => {
    await expect(row(32773, 4, [1, 5, 6, 5, 1, 2, 3, 4, 5, 6])).resolves.toEqual([grey(5, 6, 1, 2)]);
    await expect(row(32773, 4, [1, 5, 6, 251, 9])).resolves.toEqual([grey(5, 6, 9, 9)]);
    await expect(row(5, 4, lzw(256, 1, 2, 258, 260))).resolves.toEqual([grey(1, 2, 1, 2)]);
    await expect(row(5, 5, lzw(256, 1, 258, 259))).resolves.toEqual([grey(1, 1, 1, 1, 1)]);
  });

  it("is LZW without a word at its beginning, whose last code ends with its last byte", async () => {
    await expect(row(5, 4, lzw(7, 8, 258))).resolves.toEqual([grey(7, 8, 7, 8)]);
    const eight = lzw(256, 1, 2, 3, 4, 5, 6, 7);
    expect(eight).toHaveLength(9);
    await expect(row(5, 7, eight)).resolves.toEqual([grey(1, 2, 3, 4, 5, 6, 7)]);
  });

  it("is LZW of codes that become no longer than twelve bits", async () => {
    await expect(unpacked(5, lzw(256, ...Array.from({ length: 10_000 }, () => 7)))).resolves.toBe(2);
  });

  it.each([
    ["PackBits, before the byte that is repeated", 32773, [129]],
    ["PackBits, among single bytes", 32773, [9, 1, 2]],
    ["LZW, before a code", 5, [0x80]],
    ["LZW, by its own end", 5, [0x80, 0x40, 0x40]],
  ])("is refused when it ends early: %s", async (_name, compression, packed) => {
    await expect(unpacked(compression, packed)).rejects.toThrow("truncated TIFF");
  });

  it.each([
    ["a code before any other", [0x80, 0x40, 0x80]],
    ["a code that is not known yet", [0x80, 0x00, 0x60, 0x60]],
  ])("is refused when it is not LZW: %s", async (_name, packed) => {
    await expect(unpacked(5, packed)).rejects.toThrow("damaged TIFF");
  });

  it("has a byte for what it repeats", async () => {
    await expect(row(32773, 4, [253])).rejects.toThrow("truncated TIFF");
  });
});

describe("a cut or changed TIFF", () => {
  const whole = ["strips of 4, packed by 5, 8 bits, <", "tiles, packed by 8, 8 bits, >", "one colour, by PackBits"];

  it.each(whole)("ends in one of our own messages, and the next one is drawn: %s", async (name) => {
    const data = file(name);
    const expected = await drawn(data);
    const broken = [
      ...Array.from({ length: 40 }, (_value, i) => data.slice(0, Math.floor((data.length * i) / 40))),
      ...Array.from({ length: data.length }, (_value, i) => data.with(i, (data[i] as number) ^ 0xff)),
    ];
    for (const one of broken) {
      const said = await drawn(one).then(
        () => "drawn",
        (error: Error) => error.message,
      );
      expect(said).toMatch(
        /^(drawn|(damaged|truncated) TIFF|a TIFF .* is not read|it is no PNG.*|image is too large|there is nothing in it)$/,
      );
    }
    expect(await drawn(data)).toEqual(expected);
  });
});
