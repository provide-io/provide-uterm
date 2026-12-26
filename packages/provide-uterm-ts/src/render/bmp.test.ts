//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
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
