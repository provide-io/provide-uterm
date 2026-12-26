//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
import { bmpScreens, readBmp } from "./bmp.ts";
import { imageToAnsiFrames } from "./index.ts";

const { width, height, rows } = loadGolden<{
  width: number;
  height: number;
  rows: { name: string; data: string; drawn: string[] | null }[];
}>("bitmaps_golden.json");

const drawn = async (data: Uint8Array) =>
  (await imageToAnsiFrames(data, { cols: width, rows: height / 2, mode: "truecolor" })).frames;
const file = (name: string) =>
  new Uint8Array(Buffer.from(must(rows.find((row) => row.name === name)?.data, name), "base64"));
/** The same file with another number of four bytes at a place. */
const changed = (data: Uint8Array, at: number, value: number) => {
  const copy = data.slice();
  new DataView(copy.buffer).setUint32(at, value, true);
  return copy;
};

/** A bitmap without a palette of its own, whose pixels begin at `place`. */
function bitmap(size: readonly [number, number], bits: number, compression: number, rest: number[], place = 54) {
  const data = new Uint8Array(54 + rest.length);
  const view = new DataView(data.buffer);
  data.set([0x42, 0x4d]);
  view.setUint32(10, place, true);
  view.setUint32(14, 40, true);
  view.setInt32(18, size[0], true);
  view.setInt32(22, size[1], true);
  view.setUint16(28, bits, true);
  view.setUint32(30, compression, true);
  data.set(rest, 54);
  return data;
}
const pixels = async (data: Uint8Array) => [
  ...((await bmpScreens(readBmp(data), () => undefined).next()).value?.data ?? []),
];

describe("where the pixels of a bitmap are", () => {
  const LINE = [3, 2, 1, 6, 5, 4, 9, 8, 7, 0, 0, 0];
  const DRAWN = [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255];

  it("is what the file says, or behind its head when it says nothing", async () => {
    expect(await pixels(bitmap([3, 1], 24, 0, LINE))).toEqual(DRAWN);
    expect(await pixels(bitmap([3, 1], 24, 0, LINE, 0))).toEqual(DRAWN);
    expect(await pixels(bitmap([3, 1], 24, 0, [0, 0, 0, 0, ...LINE], 58))).toEqual(DRAWN);
  });

  it("is behind the masks when there are some, but also where they are when the file says so", () => {
    const masks = [0, 0xf8, 0, 0, 0xe0, 7, 0, 0, 0x1f, 0, 0, 0];
    const masked = (place: number) => readBmp(bitmap([1, 1], 16, 3, [...masks, 1, 2, 0, 0], place)).start;
    expect([0, 54, 66, 68].map(masked)).toEqual([66, 54, 66, 68]);
  });

  it("is in the file, whose head is whole", async () => {
    const said = (data: Uint8Array) =>
      pixels(data).then(
        () => "drawn",
        (error: Error) => error.message,
      );
    // The reference reads twelve bytes behind a head, whether it has masks or not.
    expect(await said(bitmap([3, 1], 24, 0, LINE.slice(0, -1)))).toBe("damaged BMP");
    expect(await said(bitmap([3, 1], 24, 0, LINE))).toBe("drawn");
    const old = [0x42, 0x4d, 0, 0, 0, 0, 0, 0, 0, 0, 26, 0, 0, 0, 12, 0, 0, 0, 1, 0, 1, 0, 1, 0, 24, 0];
    expect(await said(Uint8Array.from(old))).toBe("truncated BMP");
    expect(await said(Uint8Array.from(old.slice(0, -1)))).toBe("damaged BMP");
    expect(await said(Uint8Array.from([...old, 3, 2, 1]))).toBe("drawn");
  });

  it("begins with the first line where the height is below zero", () => {
    expect(readBmp(bitmap([1, -(2 ** 24)], 24, 0, LINE))).toMatchObject({ height: 2 ** 24, bottomUp: false });
    expect(readBmp(bitmap([1, 5], 24, 0, LINE))).toMatchObject({ height: 5, bottomUp: true });
  });
});

describe("the runs of a bitmap", () => {
  /** What a line of five pixels, whose colours are their numbers, comes to. */
  const run = async (...codes: number[]) => {
    const data = bitmap(
      [5, 1],
      8,
      1,
      [...Array.from({ length: 256 }, (_value, i) => [i, i, i, 0]).flat(), ...codes],
      1078,
    );
    return (await pixels(data)).filter((_value, i) => i % 4 === 0);
  };

  it("may end with the last pixel, in the middle of what they repeat or list", async () => {
    await expect(run(5, 7)).resolves.toEqual([7, 7, 7, 7, 7]);
    await expect(run(9, 7)).resolves.toEqual([7, 7, 7, 7, 7]);
    await expect(run(0, 5, 1, 2, 3, 4, 5)).resolves.toEqual([1, 2, 3, 4, 5]);
    await expect(run(1, 9, 0, 6, 1, 2, 3, 4)).resolves.toEqual([9, 1, 2, 3, 4]);
  });

  it("may not end before", async () => {
    await expect(run(4, 7)).rejects.toThrow("truncated BMP");
    await expect(run(4, 7, 1)).rejects.toThrow("truncated BMP");
    await expect(run(0, 5, 1, 2, 3, 4)).rejects.toThrow("truncated BMP");
    await expect(run(1, 7, 0, 1, 1, 8, 1, 8, 1, 8, 1, 8)).rejects.toThrow("truncated BMP");
  });
});

describe("a bitmap", () => {
  it.each(rows.filter((row) => row.drawn !== null))("is drawn as the reference draws it: $name", async (row) => {
    expect(await drawn(Buffer.from(row.data, "base64"))).toEqual(row.drawn);
  });

  it.each(rows.filter((row) => row.drawn === null))("is refused as the reference refuses it: $name", async (row) => {
    await expect(drawn(Buffer.from(row.data, "base64"))).rejects.toThrow(/^(damaged|truncated|a) BMP/);
  });

  const WIDTH_AT = 18;
  const HEIGHT_AT = 22;
  it.each<[string, string, number, number, string]>([
    ["without a width", "24 bits", WIDTH_AT, 0, "there is nothing in it"],
    ["without a height", "24 bits", HEIGHT_AT, 0, "there is nothing in it"],
    // It is refused by what it says of itself, before anything is made for its pixels.
    ["wider than what is read", "24 bits", WIDTH_AT, 2 ** 26, "image is too large"],
    ["higher than what is read", "runs of 8 bits, whole lines", HEIGHT_AT, 2 ** 26, "image is too large"],
    ["higher than what is read, top down", "24 bits", HEIGHT_AT, 2 ** 32 - 2 ** 24, "image is too large"],
  ])("%s is not drawn", async (_name, whole, at, value, said) => {
    await expect(drawn(changed(file(whole), at, value))).rejects.toThrow(said);
  });
});
