//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is done with what a decoder hands out, which is one of the test's own here. */

import { beforeEach, describe, expect, it, vi } from "vitest";
import { type Jpeg, jpegScreens } from "./jpeg.ts";
import type { Pixels } from "./resample.ts";
import { type WebpPicture, webpScreens } from "./webp.ts";

const decoded = vi.hoisted(() => new Map<unknown, unknown>());
const decoder = vi.hoisted(() => ({ default: async () => ({ decode: (file: unknown) => decoded.get(file) ?? null }) }));
vi.mock("@jsquash/jpeg/codec/dec/mozjpeg_dec.js", () => decoder);
vi.mock("@jsquash/webp/codec/dec/webp_dec.js", () => decoder);

const load = async () => undefined as unknown as WebAssembly.Module;
const pause = vi.fn(() => undefined);
beforeEach(() => {
  decoded.clear();
  pause.mockClear();
});

type Color = readonly [red: number, green: number, blue: number, opacity: number];
const RED: Color = [255, 0, 0, 255];
const GREEN: Color = [0, 255, 0, 255];
/** One that comes out darker when it is laid over nothing. */
const THIN: Color = [200, 0, 0, 100];
const DARKER: Color = [199, 0, 0, 100];
const OVER_GREEN: Color = [78, 154, 0, 255];
const NONE: Color = [0, 0, 0, 0];

const filled = (width: number, height: number, color: Color): Pixels => ({
  width,
  height,
  data: Uint8Array.from(Array.from({ length: width * height }, () => color).flat()),
});

describe("a picture of another size than its file says", () => {
  it.each([
    [2, 1],
    [1, 2],
  ])("is refused: %i by %i", async (width, height) => {
    const file = new Uint8Array(1);
    decoded.set(file, filled(1, 1, RED));
    const jpeg: Jpeg = { width, height, scans: 1 };
    await expect(jpegScreens(file, jpeg, load).next()).rejects.toThrow("damaged JPEG");
    const webp = { width, height, pictures: [picture(width, height, { file })] };
    await expect(webpScreens(webp, load, pause).next()).rejects.toThrow("damaged WebP");
  });

  it("is refused when there is none", async () => {
    await expect(jpegScreens(new Uint8Array(1), { width: 1, height: 1, scans: 1 }, load).next()).rejects.toThrow(
      "damaged JPEG",
    );
  });
});

function picture(width: number, height: number, more: Partial<WebpPicture> = {}): WebpPicture {
  const plain = { left: 0, top: 0, delay: 0, isBlended: true, isCleared: false, hasOpacity: true };
  return { ...plain, width, height, file: new Uint8Array(1), ...more };
}

const SIZE = 4;
/** The last screen of 4 by 4, as its rows of colours. */
async function screenAfter(...drawn: [WebpPicture, Color][]): Promise<Color[][]> {
  for (const [{ file, width, height }, color] of drawn) {
    decoded.set(file, filled(width, height, color));
  }
  let last: Uint8Array = new Uint8Array(0);
  const pictures = drawn.map(([one]) => one);
  for await (const { data } of webpScreens({ width: SIZE, height: SIZE, pictures }, load, pause)) {
    last = data;
  }
  const pixels = Array.from({ length: SIZE * SIZE }, (_value, i) => [...last.subarray(i * 4, i * 4 + 4)]);
  return Array.from({ length: SIZE }, (_value, y) => pixels.slice(y * SIZE, (y + 1) * SIZE)) as unknown as Color[][];
}
/** A screen of one colour, but for a place in it. */
const screen = (color: Color, inside: Color = color, place = { left: 0, top: 0, width: 0, height: 0 }): Color[][] =>
  Array.from({ length: SIZE }, (_row, y) =>
    Array.from({ length: SIZE }, (_value, x) =>
      x >= place.left && x < place.left + place.width && y >= place.top && y < place.top + place.height
        ? inside
        : color,
    ),
  );
const whole = (more: Partial<WebpPicture> = {}) => picture(SIZE, SIZE, more);

describe("a moving WebP", () => {
  it("lays a picture over the one before, as far as it can be seen through", async () => {
    await expect(screenAfter([whole(), GREEN], [whole(), THIN])).resolves.toEqual(screen(OVER_GREEN));
    await expect(screenAfter([whole(), GREEN], [whole(), RED])).resolves.toEqual(screen(RED));
    await expect(screenAfter([whole(), GREEN], [whole(), NONE])).resolves.toEqual(screen(GREEN));
    const place = { left: 1, top: 2, width: 2, height: 1 };
    await expect(screenAfter([whole(), GREEN], [picture(2, 1, place), THIN])).resolves.toEqual(
      screen(GREEN, OVER_GREEN, place),
    );
  });

  it("puts one in the place of what is there when it says so", async () => {
    const place = { left: 1, top: 2, width: 2, height: 1 };
    const drawn = screenAfter([whole(), GREEN], [picture(2, 1, { ...place, isBlended: false }), THIN]);
    await expect(drawn).resolves.toEqual(screen(GREEN, THIN, place));
  });

  it("empties the place of one that says so, and lays the next one there as it is", async () => {
    for (const place of [
      { left: 1, top: 1, width: 2, height: 2 },
      { left: 0, top: 1, width: SIZE, height: 2 },
      { left: 1, top: 0, width: 2, height: SIZE },
    ]) {
      const cleared = picture(place.width, place.height, { ...place, isCleared: true });
      await expect(screenAfter([whole(), GREEN], [cleared, RED], [whole(), THIN])).resolves.toEqual(
        screen(OVER_GREEN, THIN, place),
      );
      await expect(screenAfter([whole(), GREEN], [cleared, RED], [whole(), NONE])).resolves.toEqual(
        screen(GREEN, NONE, place),
      );
    }
  });

  it("lays one on an empty screen as it is", async () => {
    await expect(screenAfter([whole(), THIN])).resolves.toEqual(screen(THIN));
    await expect(screenAfter([whole({ isCleared: true }), GREEN], [whole(), THIN])).resolves.toEqual(screen(THIN));
    // All of it was emptied, though none of the pictures had all of it.
    const small = picture(1, 1, { isCleared: true });
    await expect(screenAfter([small, GREEN], [whole(), THIN])).resolves.toEqual(screen(THIN));
    await expect(
      screenAfter([whole(), GREEN], [whole({ isCleared: true }), GREEN], [small, RED], [whole(), THIN]),
    ).resolves.toEqual(screen(THIN));
  });

  it("lays one over nothing where only a part has been drawn", async () => {
    const small = { left: 0, top: 0, width: 1, height: 1 };
    await expect(screenAfter([picture(1, 1), GREEN], [whole(), THIN])).resolves.toEqual(
      screen(DARKER, OVER_GREEN, small),
    );
    await expect(
      screenAfter([picture(1, 1), GREEN], [picture(1, 1, { isCleared: true }), RED], [whole(), THIN]),
    ).resolves.toEqual(screen(DARKER, THIN, small));
  });

  it("asks to be interrupted for each picture and each of its rows", async () => {
    await screenAfter([whole(), GREEN], [picture(1, 2), RED]);
    expect(pause).toHaveBeenCalledTimes(1 + SIZE + 1 + 2);
  });
});
