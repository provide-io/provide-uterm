//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, describe, expect, it, vi } from "vitest";
import { loadCodec } from "../server/picture-codecs.ts";
import { loadGolden, must } from "../testing/golden.ts";
import type { CodecFormat, LoadCodec } from "./codecs.ts";
import { imageToAnsiFrames } from "./index.ts";
import { readJpeg } from "./jpeg.ts";
import { readWebp } from "./webp.ts";

const { width, height, rows } = loadGolden<{
  width: number;
  height: number;
  rows: { name: string; data: string; drawn: string[] | null; fps: number | null }[];
}>("photos_golden.json");

/** What the reference reads and this port does not. */
const NOT_READ = "JPEG, CMYK";

const draw = (data: Uint8Array, codec: LoadCodec | undefined = loadCodec) =>
  imageToAnsiFrames(data, { cols: width, rows: height / 2, mode: "truecolor", codec });
const file = (name: string) =>
  new Uint8Array(Buffer.from(must(rows.find((row) => row.name === name)?.data, name), "base64"));
const said = (drawing: Promise<unknown>) =>
  drawing.then(
    () => "drawn",
    (error: unknown) => (error instanceof Error ? error.message : `no error, but ${String(error)}`),
  );
const JPEG = "JPEG, thinned 0";
const PROGRESSIVE = "JPEG, thinned 2, progressive";
const WEBP = "WebP, RGBA";
const MOVING = "moving WebP, a small first frame";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("a JPEG or WebP", () => {
  it.each(rows.filter((row) => row.drawn !== null && row.name !== NOT_READ))(
    "is drawn as the reference draws it: $name",
    async (row) => {
      const { frames, fps } = await draw(Buffer.from(row.data, "base64"));
      expect({ frames, fps }).toEqual({ frames: row.drawn, fps: row.fps });
    },
  );

  it.each(rows.filter((row) => row.drawn === null))("is refused as the reference refuses it: $name", async (row) => {
    expect(await said(draw(Buffer.from(row.data, "base64")))).toMatch(
      /^((damaged|truncated) (JPEG|WebP)|there is nothing in it|image is too large)$/,
    );
  });

  it("with colours for a press is refused by name", async () => {
    expect(await said(draw(file(NOT_READ)))).toBe("a JPEG with CMYK colours is not read");
  });
});

describe("the decoders", () => {
  it("are loaded only for the format that comes", async () => {
    const asked: CodecFormat[] = [];
    const codec: LoadCodec = (format) => {
      asked.push(format);
      return loadCodec(format);
    };
    const png = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
      "base64",
    );
    await draw(png, codec);
    // Neither for one that is refused by what it says of itself.
    await said(draw(file(NOT_READ), codec));
    await said(draw(file("WebP, without a picture"), codec));
    expect(asked).toEqual([]);
    await draw(file(JPEG), codec);
    expect(asked).toEqual(["jpeg"]);
    await draw(file(MOVING), codec);
    expect(asked).toEqual(["jpeg", "webp"]);
  });

  it("may not be there", async () => {
    const drawing = imageToAnsiFrames(file(JPEG), { cols: 1, rows: 1, mode: "16" });
    expect(await said(drawing)).toBe("there is no decoder for it here");
  });

  it.each([JPEG, WEBP])("that cannot be loaded are said to be so: %s", async (name) => {
    expect(await said(draw(file(name), () => Promise.reject(new Error("no such file"))))).toBe("no such file");
  });
});

/** The same file with another byte at a place. */
const changed = (data: Uint8Array, at: number, ...values: number[]) => {
  const copy = data.slice();
  copy.set(values, at);
  return copy;
};
const placeOf = (data: Uint8Array, ...bytes: number[]) =>
  data.findIndex((_value, i) => bytes.every((byte, n) => data[i + n] === byte));

describe("what a file says of itself", () => {
  it("is refused when it is too large, before a decoder is asked for", async () => {
    const codec = vi.fn(loadCodec);
    const jpeg = file(JPEG);
    const size = placeOf(jpeg, 0xff, 0xc0) + 5;
    expect(await said(draw(changed(jpeg, size, 0x40, 0, 0x10, 1), codec))).toBe("image is too large");
    expect(await said(draw(changed(jpeg, size, 0, 0), codec))).toBe("there is nothing in it");
    const webp = file(MOVING);
    // The width and height of the whole, each less one, in three bytes.
    expect(await said(draw(changed(webp, 24, 0xff, 0xff, 0, 0, 4, 0), codec))).toBe("image is too large");
    expect(codec).not.toHaveBeenCalled();
  });

  it("counts the scans of a JPEG, each of which goes over all of it", async () => {
    const jpeg = file(PROGRESSIVE);
    const size = placeOf(jpeg, 0xff, 0xc2) + 5;
    const large = changed(jpeg, size, 0x20, 0, 0x20, 0);
    expect(readJpeg(large)).toEqual({ width: 8192, height: 8192, scans: 10 });
    const codec = vi.fn(() => Promise.reject(new Error("asked")));
    expect(await said(draw(large, codec))).toBe("asked");
    // Seven more empty scans: 17 in all, and 16 are usual.
    const scan = [0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0];
    const more = Uint8Array.from([
      ...large.subarray(0, -2),
      ...Array.from({ length: 7 }, () => scan).flat(),
      0xff,
      0xd9,
    ]);
    expect(readJpeg(more).scans).toBe(17);
    expect(await said(draw(more, codec))).toBe("image is too large");
    expect(await said(draw(more.with(size, 0x1e), codec))).toBe("asked");
  });

  it.each<[string, Uint8Array, string]>([
    ["a JPEG with two sizes", twice(file(JPEG)), "damaged JPEG"],
    ["a size that is too short", changed(file(JPEG), placeOf(file(JPEG), 0xff, 0xc0) + 2, 0, 7), "damaged JPEG"],
    ["a segment without a length", Uint8Array.from([0xff, 0xd8, 0xff, 0xe0, 0]), "truncated JPEG"],
    ["a WebP without a length", changed(file(WEBP).subarray(0, 12), 4, 0, 0), "damaged WebP"],
    [
      "a WebP that ends in its head",
      Uint8Array.from([...changed(file(WEBP).subarray(0, 12), 4, 7, 0), 1, 2, 3]),
      "truncated",
    ],
    ["a WebP whose first part is short", part("VP8X", 10, 9), "damaged WebP"],
    ["pixels that begin with something else", changed(file("WebP, RGB"), 23, 0), "damaged WebP"],
    ["pixels without a size", part("VP8 ", 9), "damaged WebP"],
    ["packed pixels that begin with something else", changed(file("WebP, RGB, without loss"), 20, 0), "damaged WebP"],
    ["packed pixels without a size", part("VP8L", 4), "damaged WebP"],
    [
      "another size than the frame's",
      changed(file(MOVING), placeOf(file(MOVING), 0x41, 0x4e, 0x4d, 0x46) + 14, 9),
      "damaged WebP",
    ],
    [
      "another height than the frame's",
      changed(file(MOVING), placeOf(file(MOVING), 0x41, 0x4e, 0x4d, 0x46) + 17, 9),
      "damaged WebP",
    ],
  ])("is refused with %s", async (_name, data, message) => {
    const codec = vi.fn(loadCodec);
    expect(await said(draw(data, codec))).toContain(message);
    expect(codec).not.toHaveBeenCalled();
  });

  it("is refused with a frame that is too short", async () => {
    const whole = [...part("VP8X", 10).subarray(12).with(8, 2), ...part("ANMF", 15).subarray(12)];
    const data = Uint8Array.from([...part("VP8X", 0).subarray(0, 12), ...whole]);
    data[4] = data.length - 8;
    expect(() => readWebp(data, 9)).toThrow("damaged WebP");
  });

  it("is looked for in one frame more than there may be, and in no other", () => {
    expect([0, 1, 6, 7].map((most) => readWebp(file(MOVING), most).pictures.length)).toEqual([1, 2, 7, 7]);
  });
});

describe("the markers of a JPEG", () => {
  const read = (...bytes: number[]) =>
    said(Promise.resolve().then(() => readJpeg(Uint8Array.from([0xff, 0xd8, ...bytes]))));
  const START = [0xff, 0xc0, 0, 8, 8, 0, 2, 0, 1, 0];
  const SCAN = [0xff, 0xda, 0, 2];
  const END = [0xff, 0xd9];

  it("say its size and its scans", () => {
    const all = (...bytes: number[]) => readJpeg(Uint8Array.from([0xff, 0xd8, ...bytes]));
    const size = { width: 1, height: 2 };
    expect(all(...START, ...SCAN, ...END)).toEqual({ ...size, scans: 1 });
    // A 0 stands for the byte before it, and a restart or one more 0xFF for nothing.
    const between = [7, 0xff, 0, 7, 0xff, 0xd0, 7, 0xff, 0xd7, 7, 0xff];
    expect(all(...START, ...SCAN, ...between, ...SCAN, ...END)).toEqual({ ...size, scans: 2 });
    // The last kind that says a size, and one below all of them that looks like it.
    expect(all(...START.with(1, 0xcf), ...SCAN, ...END)).toEqual({ ...size, scans: 1 });
    expect(all(...START.with(1, 0x02).with(8, 9), ...START, ...SCAN, ...END)).toEqual({ ...size, scans: 1 });
  });

  it("have to be there", async () => {
    await expect(read(...SCAN, ...END)).resolves.toBe("damaged JPEG");
    await expect(read(...START, ...END)).resolves.toBe("damaged JPEG");
    await expect(read(...START, ...SCAN)).resolves.toBe("truncated JPEG");
    await expect(read(...START, ...SCAN, 0xff)).resolves.toBe("truncated JPEG");
    await expect(read(...START, 0xff)).resolves.toBe("truncated JPEG");
    await expect(read(0, 2, 0, 1, 1)).resolves.toBe("truncated JPEG");
  });
});

/** A WebP of these parts. */
const webp = (...parts: [name: string, body: readonly number[]][]) => {
  const bytes = parts.flatMap(([name, body]) => [
    ...Buffer.from(name),
    ...[body.length, 0, 0, 0],
    ...body,
    ...(body.length % 2 === 1 ? [0] : []),
  ]);
  return Uint8Array.from([...Buffer.from("RIFF"), bytes.length + 4, 0, 0, 0, ...Buffer.from("WEBP"), ...bytes]);
};

describe("the parts of a WebP", () => {
  const LOSSY = [0, 0, 0, 0x9d, 0x01, 0x2a, 3, 0, 2, 0];
  /** 414 by 5, by the bits after the first byte, with the same bytes at the same place as the other. */
  const LOSSLESS = [0x2f, 0x9d, 0x01, 0x9d, 0x01, 0x2a, 0, 0, 0, 0];
  const SCREEN = [0, 0, 0, 0, 2, 0, 0, 1, 0, 0];
  const ALONE = { left: 0, top: 0, delay: 0, isBlended: false, isCleared: false };

  it("say how large the picture is, and whether it can be seen through", () => {
    const lossy = readWebp(webp(["VP8 ", LOSSY]), 1);
    expect(lossy).toMatchObject({ width: 3, height: 2, pictures: [{ ...ALONE, hasOpacity: false }] });
    const small = LOSSLESS.slice(0, 5).with(3, 0).with(4, 0);
    const lossless = readWebp(webp(["VP8L", small]), 1);
    expect(lossless).toMatchObject({ width: 414, height: 1, pictures: [{ ...ALONE, hasOpacity: false }] });
    const thin = readWebp(webp(["VP8L", small.with(4, 0x10)]), 1);
    expect(thin.pictures[0]?.hasOpacity).toBe(true);
    expect(readWebp(webp(["VP8L", LOSSLESS.with(3, 0x9d).with(4, 0x01)]), 1).width).toBe(414);
  });

  it("preserves both dimension bytes when a VP8 frame has a separate alpha plane", () => {
    // VP8 stores 259 × 514. VP8X stores width and height minus one in little-endian order.
    const data = webp(
      ["VP8X", [0x10, 0, 0, 0, 2, 1, 0, 1, 2, 0]],
      ["ALPH", [0, 1]], // codespell:ignore alph
      ["VP8 ", [...LOSSY.slice(0, 6), 3, 1, 2, 2]],
    );
    const picture = readWebp(data, 1).pictures[0];
    expect(picture).toMatchObject({ width: 259, height: 514, hasOpacity: true });
    expect(picture?.file).toEqual(data);
  });

  it("are given to the decoder with an opacity of their own, but only where it counts", () => {
    const opacity: [string, number[]] = ["ALPH", [0, 1]]; // codespell:ignore alph
    const screen: [string, number[]] = ["VP8X", SCREEN];
    const own = readWebp(webp(screen, opacity, ["VP8 ", LOSSY]), 1).pictures[0];
    expect(own?.hasOpacity).toBe(true);
    expect(own?.file).toEqual(webp(["VP8X", SCREEN.with(0, 0x10)], opacity, ["VP8 ", LOSSY]));
    const other = readWebp(
      webp(["VP8X", [...SCREEN.slice(0, 4), 157, 1, 0, 0, 0, 0]], opacity, ["VP8L", [0x2f, 157, 1, 0, 0]]),
      1,
    );
    expect(other.pictures[0]?.hasOpacity).toBe(false);
    expect(other.pictures[0]?.file).toEqual(webp(["VP8L", [0x2f, 157, 1, 0, 0]]));
  });

  it("may be empty, and last", () => {
    const moving = file(MOVING);
    const more = Uint8Array.from([...moving, ...Buffer.from("NONE"), 0, 0, 0, 0]);
    new DataView(more.buffer).setUint32(4, more.length - 8, true);
    expect(readWebp(more, 9)).toEqual(readWebp(moving, 9));
  });

  it.each<[string, Uint8Array, string]>([
    ["pixels that end before their size", webp(["VP8 ", LOSSY.slice(0, 9)]), "damaged WebP"],
    ["packed pixels that end before their size", webp(["VP8L", LOSSLESS.slice(0, 4)]), "damaged WebP"],
    ["pixels that begin like packed ones", webp(["VP8 ", LOSSLESS.slice(0, 5)]), "damaged WebP"],
    ["packed pixels that begin like others", webp(["VP8L", LOSSY]), "damaged WebP"],
    ["less than it says", webp(["VP8 ", LOSSY]).with(4, 24), "truncated WebP"],
    ["a screen that ends before its height", webp(["VP8X", SCREEN.slice(0, 9)], ["VP8 ", LOSSY]), "damaged WebP"],
    ["another width than its screen's", webp(["VP8X", SCREEN.with(4, 3)], ["VP8 ", LOSSY]), "damaged WebP"],
    ["another height than its screen's", webp(["VP8X", SCREEN.with(7, 2)], ["VP8 ", LOSSY]), "damaged WebP"],
  ])("are refused with %s", (_name, data, message) => {
    expect(() => readWebp(data, 1)).toThrow(message);
  });
});

/** The size of a JPEG a second time. */
function twice(data: Uint8Array): Uint8Array {
  const at = placeOf(data, 0xff, 0xc0);
  const size = data.subarray(at, at + 19);
  return Uint8Array.from([...data.subarray(0, at), ...size, ...data.subarray(at)]);
}

/** A WebP with one part of so many zeros. */
function part(name: string, length: number, said = length): Uint8Array {
  const body = [...Buffer.from(name), said, 0, 0, 0, ...new Uint8Array(length + (length % 2))];
  return Uint8Array.from([...Buffer.from("RIFF"), body.length + 4, 0, 0, 0, ...Buffer.from("WEBP"), ...body]);
}

describe("a decoder", () => {
  const OURS =
    /^(drawn|(damaged|truncated) (JPEG|WebP)|a JPEG with CMYK colours is not read|it is no PNG.*|image is too large|there is nothing in it)$/;

  it.each([JPEG, PROGRESSIVE, "JPEG, restarts", WEBP, "WebP, RGBA, without loss", MOVING])(
    "ends a cut or changed file in one of our own messages, and draws the next one: %s",
    async (name) => {
      const data = file(name);
      const expected = await draw(data);
      const log = vi.spyOn(console, "log").mockReturnValue();
      const warn = vi.spyOn(console, "warn").mockReturnValue();
      const step = Math.ceil(data.length / 150);
      const places = Array.from({ length: Math.floor(data.length / step) }, (_value, i) => i * step);
      for (const at of places) {
        expect(await said(draw(data.slice(0, at)))).toMatch(OURS);
        expect(await said(draw(changed(data, at, (data[at] as number) ^ 0xff)))).toMatch(OURS);
      }
      expect(await draw(data)).toEqual(expected);
      expect([log.mock.calls, warn.mock.calls]).toEqual([[], []]);
    },
  );
});
