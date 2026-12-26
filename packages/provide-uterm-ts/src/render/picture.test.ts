//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { imageToAnsiFrames, MAX_FRAMES, pauses, readGif } from "./index.ts";
import { readPng } from "./png.ts";

interface Row {
  name: string;
  data: string;
  cols: number;
  rows: number;
  frames: string[];
  fps: number;
}

const golden = loadGolden<{ rows: Row[] }>("pictures_golden.json");

describe("a picture is drawn as the reference draws it", () => {
  it.each(golden.rows)("$name", async ({ data, cols, rows, frames, fps }) => {
    const drawn = await imageToAnsiFrames(Buffer.from(data, "base64"), { cols, rows, mode: "truecolor" });
    expect(drawn.frames).toEqual(frames);
    expect(drawn.fps).toBeCloseTo(fps, 9);
  });
});

const SMALL = { cols: 2, rows: 1, mode: "truecolor" } as const;
const file = (name: string) => {
  const row = golden.rows.find((candidate) => candidate.name.startsWith(name)) as Row;
  return new Uint8Array(Buffer.from(row.data, "base64"));
};
const PNG = file("PNG, colours, 8 bits:");
const APNG = file("APNG, pictures that stay");
const GIF = file("GIF, few colours");

/** Where the body of a file's part begins. */
const partAt = (data: Uint8Array, name: string) => Buffer.from(data).indexOf(name) + name.length;
/** The same file with other bytes at a place. */
const changed = (data: Uint8Array, at: number, ...bytes: number[]) => {
  const copy = data.slice();
  copy.set(bytes, at);
  return copy;
};
const joined = (...parts: (Uint8Array | string)[]) =>
  new Uint8Array(Buffer.concat(parts.map((part) => (typeof part === "string" ? Buffer.from(part, "latin1") : part))));
/** A GIF of 4x4 with these blocks after its table of four colours. */
const gif = (...blocks: number[]) =>
  joined(
    "GIF89a",
    new Uint8Array([4, 0, 4, 0, 0x81, 0, 0]),
    new Uint8Array([9, 8, 7, 1, 1, 1, 2, 2, 2, 3, 3, 3]),
    new Uint8Array(blocks),
  );
const PICTURE_OF = (width: number, height: number) => [0x2c, 0, 0, 0, 0, width, 0, height, 0, 0];
/** A picture of one pixel. */
const DOT = [...PICTURE_OF(1, 1), 2, 1, 0x44, 0];

const damagedPng = "damaged PNG";

describe("what is not drawn", () => {
  it.each<[string, Uint8Array, string]>([
    ["nothing", new Uint8Array(0), "it is no PNG, GIF, JPEG, WebP, BMP or TIFF"],
    ["text", joined("<html>"), "it is no PNG, GIF, JPEG, WebP, BMP or TIFF"],
    ...[
      ...["\xff\xd8\x00", "\xff\x00\xff", "\x00\xd8\xff"],
      ...["RIFF\x04\x00\x00\x00WAVE", "RIFX\x04\x00\x00\x00WEBP"],
      "Bm".padEnd(66, "\0"),
    ].map((text): [string, Uint8Array, string] => [
      `what begins almost like a picture, ${JSON.stringify(text.slice(0, 12))}`,
      joined(text),
      "it is no PNG, GIF, JPEG, WebP, BMP or TIFF",
    ]),
    ["a PNG without a header", joined(PNG.subarray(0, 8), PNG.subarray(33)), damagedPng],
    ["a PNG of a kind there is not", changed(PNG, partAt(PNG, "IHDR") + 9, 5), damagedPng],
    ["a PNG of a depth its kind has not", changed(PNG, partAt(PNG, "IHDR") + 8, 4), damagedPng],
    ["a PNG with a header and no picture", PNG.subarray(0, 33), damagedPng],
    ["a PNG that ends in its picture", joined(PNG.subarray(0, partAt(PNG, "IDAT") + 9)), damagedPng],
    ["a PNG without the second half of its picture", joined(PNG.subarray(0, partAt(PNG, "IDAT") + 100)), damagedPng],
    ["a PNG whose picture is not packed", changed(PNG, partAt(PNG, "IDAT"), 1, 2, 3, 4), "truncated PNG"],
    ["a PNG without a width", changed(PNG, partAt(PNG, "IHDR"), 0, 0, 0, 0), "there is nothing in it"],
    ["a PNG larger than what is read", changed(PNG, partAt(PNG, "IHDR"), 0, 1, 0, 0, 0, 1, 0, 0), "image is too large"],
    ["a part outside its APNG", changed(APNG, partAt(APNG, "fcTL") + 15, 1), "image is too large"],
    ["a GIF without a picture", gif(0x3b), "there is nothing in it"],
    ["a GIF whose picture has no width", gif(...PICTURE_OF(0, 4), 2, 0), "there is nothing in it"],
    ["a GIF whose picture has no height", gif(...PICTURE_OF(4, 0), 2, 0), "there is nothing in it"],
    ["a GIF of which one picture has no width", gif(...DOT, ...PICTURE_OF(0, 4), 2, 0), "there is nothing in it"],
    ["a GIF whose screen has no width", changed(gif(...DOT), 6, 0), "there is nothing in it"],
    ["a GIF whose picture lies below its screen", gif(0x2c, 0, 0, 1, 0, 4, 0, 4, 0, 0, 2, 0), "image is too large"],
    ["a GIF whose picture lies beside its screen", gif(0x2c, 1, 0, 0, 0, 4, 0, 4, 0, 0, 2, 0), "image is too large"],
    ["a GIF with codes of no bits", gif(...PICTURE_OF(4, 4), 0, 1, 0, 0), "damaged GIF"],
    ["a GIF with codes that are too long", gif(...PICTURE_OF(4, 4), 12, 1, 0, 0), "damaged GIF"],
    ["a GIF whose codes end early", gif(...PICTURE_OF(4, 4), 2, 1, 0x04, 0), "truncated GIF"],
    ["a GIF that says its end early", gif(...PICTURE_OF(4, 4), 2, 1, 0x05, 0), "truncated GIF"],
    // The first code can stand for no pixels that came before it.
    ["a GIF that begins with a code of before", gif(...PICTURE_OF(4, 4), 2, 1, 0b110_100, 0), "damaged GIF"],
    ["a GIF with a code that is not known yet", gif(...PICTURE_OF(4, 4), 2, 2, 0b11_000_100, 1, 0), "damaged GIF"],
  ])("%s", async (_name, data, said) => {
    await expect(imageToAnsiFrames(data, SMALL)).rejects.toThrow(said);
  });

  it("a PNG whose row has a filter there is not", async () => {
    const { deflateSync } = await import("node:zlib");
    const packed = deflateSync(new Uint8Array(11 * 34).fill(5));
    const part = joined(new Uint8Array([0, 0, 0, packed.length]), "IDAT", packed, "crc!");
    await expect(imageToAnsiFrames(joined(PNG.subarray(0, 33), part), SMALL)).rejects.toThrow(damagedPng);
  });

  it.each([
    [0, 1],
    [1001, 1],
    [1, 0],
    [1, 501],
    [Number.NaN, 1],
  ])("at a size that no frame has: %s by %s", async (cols, rows) => {
    await expect(imageToAnsiFrames(PNG, { ...SMALL, cols, rows })).rejects.toThrow(
      `size ${cols}x${rows} is outside 1x1 to 1000x500`,
    );
  });

  it("but at the largest size that a frame has, it is", async () => {
    const { frames } = await imageToAnsiFrames(gif(...DOT), { cols: 1000, rows: 500, mode: "16" });
    expect(frames[0]?.split("\r\n")).toHaveLength(501);
    // Seconds of work on a machine that does much else.
  }, 60_000);

  it("more frames than there may be, without looking at the rest", async () => {
    const one = [...PICTURE_OF(1, 1), 2, 1, 0x44, 0];
    const many = (count: number) => gif(...Array.from({ length: count }, () => one).flat());
    await expect(imageToAnsiFrames(many(MAX_FRAMES + 1), SMALL)).rejects.toThrow("image is too large");
    expect(readGif(many(MAX_FRAMES + 50), MAX_FRAMES).pictures).toHaveLength(MAX_FRAMES + 1);
    expect((await imageToAnsiFrames(many(MAX_FRAMES), { cols: 1, rows: 1, mode: "16" })).frames).toHaveLength(
      MAX_FRAMES,
    );
  });

  it("more pixels in all frames together than there may be", async () => {
    // 8192 by 8192 is as much as one may have. Four of them are as much as all may, and five are not.
    const large = [0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 1, 0x44, 0];
    const screen = (count: number) => {
      const data = gif(...Array.from({ length: count }, () => large).flat());
      return changed(data, 6, 0, 32, 0, 32);
    };
    await expect(imageToAnsiFrames(screen(5), SMALL)).rejects.toThrow("image is too large");
    await expect(imageToAnsiFrames(changed(screen(1), 6, 1, 32), SMALL)).rejects.toThrow("image is too large");
  });

  it("more than may be written", async () => {
    const { frames } = await imageToAnsiFrames(APNG, SMALL);
    const all = frames.join("").length;
    const limits = { framePixels: 1e6, pixels: 1e6, outputChars: all, tooLarge: "too much" };
    const drawn = (less: object) => imageToAnsiFrames(APNG, { ...SMALL, limits: { ...limits, ...less } });
    expect((await drawn({})).frames).toEqual(frames);
    await expect(drawn({ outputChars: all - 1 })).rejects.toThrow("too much");
  });

  it("more pixels than its host has room for", async () => {
    const { width, height, pictures } = readPng(APNG);
    const framePixels = width * height;
    const limits = { framePixels, pixels: framePixels * pictures.length, outputChars: 1e6, tooLarge: "too much" };
    const drawn = (less: object) => imageToAnsiFrames(APNG, { ...SMALL, limits: { ...limits, ...less } });
    expect((await drawn({})).frames).toHaveLength(pictures.length);
    await expect(drawn({ framePixels: framePixels - 1 })).rejects.toThrow("too much");
    await expect(drawn({ pixels: limits.pixels - 1 })).rejects.toThrow("too much");
  });
});

describe("a file with something odd in it", () => {
  const drawn = async (data: Uint8Array) => (await imageToAnsiFrames(data, SMALL)).frames;

  it("is read up to a part that is not whole", async () => {
    expect(await drawn(joined(PNG.subarray(0, -12), new Uint8Array([0, 0, 1, 0]), "tEXt"))).toEqual(await drawn(PNG));
  });

  it.each([
    ["fcTL", "a picture's place that is too short is none"],
    ["fdAT", "a picture's data before its place is left out"],
  ])("%s: %s", async (name) => {
    const part = joined(new Uint8Array([0, 0, 0, 5]), name, "12345", "crc!");
    expect(await drawn(joined(PNG.subarray(0, 33), part, PNG.subarray(33)))).toEqual(await drawn(PNG));
  });

  it("has black for a colour that its palette lacks", async () => {
    const data = file("PNG, a palette, 8 bits:");
    const at = partAt(data, "PLTE");
    // One colour is left, and the rest of the table is a part that nobody reads.
    const short = joined(
      data.subarray(0, at - 8),
      new Uint8Array([0, 0, 0, 0]),
      "PLTE",
      "crc!",
      data.subarray(at + 48 + 4),
    );
    expect(await drawn(short)).toEqual(["\x1b[H\x1b[38;2;0;0;0;48;2;0;0;0m▄▄\x1b[0m\r\n"]);
  });

  it("hides no colour that is not whole", async () => {
    const part = joined(new Uint8Array([0, 0, 0, 5]), "tRNS", "12345", "crc!");
    expect(await drawn(joined(PNG.subarray(0, 33), part, PNG.subarray(33)))).toEqual(await drawn(PNG));
  });

  it("has the first colour for one that a GIF's table lacks, and black without a table", async () => {
    const bare = joined("GIF87a", new Uint8Array([1, 0, 1, 0, 0, 0, 0, ...PICTURE_OF(1, 1), 2, 1, 0x44, 0]));
    expect(await drawn(bare)).toEqual(["\x1b[H\x1b[38;2;0;0;0;48;2;0;0;0m▄▄\x1b[0m\r\n"]);
    // One pixel of the seventh colour of a table of four.
    const beyond = gif(...PICTURE_OF(1, 1), 3, 1, 0x78, 0);
    const alone = changed(beyond, 6, 1, 0, 1, 0);
    expect(await drawn(alone)).toEqual(["\x1b[H\x1b[38;2;9;8;7;48;2;9;8;7m▄▄\x1b[0m\r\n"]);
  });

  it("reads past what a GIF says besides its pictures", async () => {
    const comment = [0x21, 0xfe, 3, 1, 2, 3, 0];
    const picture = [...PICTURE_OF(1, 1), 2, 1, 0x44, 0];
    expect(await drawn(gif(...comment, ...picture, ...comment, 0x3b))).toEqual(await drawn(gif(...picture)));
  });

  it("leaves out what a GIF's codes have beyond the picture", async () => {
    // Red, and then red twice, of which the second is one too many.
    const codes = [2, 2, 0b10_000_100, 0b0101_0001, 0];
    const one = (width: number) => changed(gif(...PICTURE_OF(width, 1), ...codes), 6, width, 0, 1, 0);
    expect(await drawn(one(2))).toEqual(await drawn(changed(one(2), one(2).length - 2, 0b0101_0001)));
  });

  it("moves as fast as a GIF's first picture says, in hundredths of a second", async () => {
    const shown = (delay: number) => [0x21, 0xf9, 4, 0, delay, 0, 0, 0, ...DOT];
    expect((await imageToAnsiFrames(gif(...shown(20), ...shown(50)), SMALL)).fps).toBe(5);
  });

  it("has a delay of 1/100 s for one that is divided by nothing", async () => {
    const at = partAt(APNG, "fcTL") + 20;
    expect((await imageToAnsiFrames(changed(APNG, at, 0, 5, 0, 0), SMALL)).fps).toBe(20);
  });
});

describe("work that takes long", () => {
  it("lets others in between once it has taken a while", async () => {
    let clock = 0;
    const pause = pauses(() => clock);
    expect(pause()).toBeUndefined();
    clock = 9.9;
    expect(pause()).toBeUndefined();
    clock = 10;
    let others = false;
    setTimeout(() => {
      others = true;
    }, 0);
    await pause();
    expect(others).toBe(true);
    expect(pause()).toBeUndefined();
    clock = 20;
    expect(pause()).toBeInstanceOf(Promise);
  });

  it.each([
    ["PNG", PNG],
    ["APNG", APNG],
    ["GIF", GIF],
  ])("asks to be interrupted at every row: %s", async (_name, data) => {
    let asked = 0;
    await imageToAnsiFrames(data, SMALL, () => {
      asked += 1;
      return undefined;
    });
    // Reading, making it lighter, both directions, and back.
    expect(asked).toBeGreaterThan(4 * 9);
  });
});
