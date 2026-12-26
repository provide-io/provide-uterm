//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading a WebP, and a moving one.
 *
 * The decoder takes a single picture. So the frames of a moving one are cut out
 * here, each made into a file of its own, and laid over each other as libwebp's
 * own player does it, down to its rounding.
 */

import { type Decode, type LoadCodec, startCodec } from "./codecs.ts";
import type { Pause } from "./pauses.ts";
import type { Pixels } from "./resample.ts";

const DAMAGED = "damaged WebP";
const TRUNCATED = "truncated WebP";

/** The name of the part that has the opacity of a picture whose pixels lost something. */
const OPACITY = "ALPH"; // codespell:ignore alph
/** What a part of the file begins with: four letters, and how long it is. */
const HEAD = 8;

/** One picture of the file, not decoded yet. */
export interface WebpPicture {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Seconds until the next one. */
  delay: number;
  /** Whether it is laid over what is there, or takes its place. */
  isBlended: boolean;
  /** Whether its place is emptied after it. */
  isCleared: boolean;
  /** Whether there may be something to see through it. */
  hasOpacity: boolean;
  /** The file it would be if it were the only one. */
  file: Uint8Array;
}

/** What a file holds. */
export interface Webp {
  width: number;
  height: number;
  pictures: WebpPicture[];
}

interface Part {
  name: string;
  /** All of it, with its head and what fills it up to an even length. */
  whole: Uint8Array;
  body: Uint8Array;
}

const letters = (data: Uint8Array, at: number) => String.fromCharCode(...data.subarray(at, at + 4));
/** A number of three bytes, the least first. */
const three = (data: Uint8Array, at: number) =>
  (data[at] as number) | ((data[at + 1] as number) << 8) | ((data[at + 2] as number) << 16);

/** Whether these are the bytes of a WebP. */
export function isWebp(data: Uint8Array): boolean {
  return letters(data, 0) === "RIFF" && letters(data, 8) === "WEBP";
}

function lengthAt(data: Uint8Array, at: number): number {
  return at + 4 <= data.length ? new DataView(data.buffer, data.byteOffset + at).getUint32(0, true) : Number.NaN;
}

function* partsOf(data: Uint8Array): Generator<Part> {
  let at = 0;
  while (at < data.length) {
    const end = at + HEAD + lengthAt(data, at + 4);
    if (!(end <= data.length)) {
      throw new Error(TRUNCATED);
    }
    const next = end + (end % 2);
    yield { name: letters(data, at), whole: data.subarray(at, next), body: data.subarray(at + HEAD, end) };
    at = next;
  }
}

/** How large the picture in a part is, and whether there is opacity in it. */
function pictureIn({ name, body }: Part): { width: number; height: number; hasOpacity: boolean } {
  if (name === "VP8 " && body.length >= 10 && three(body, 3) === 0x2a019d) {
    const two = (at: number) => ((body[at] as number) | ((body[at + 1] as number) << 8)) & 0x3fff;
    return { width: two(6), height: two(8), hasOpacity: false };
  }
  if (name === "VP8L" && body.length >= 5 && body[0] === 0x2f) {
    const bits = new DataView(body.buffer, body.byteOffset).getUint32(1, true);
    return { width: (bits & 0x3fff) + 1, height: ((bits >> 14) & 0x3fff) + 1, hasOpacity: ((bits >> 28) & 1) === 1 };
  }
  throw new Error(DAMAGED);
}

/** A file of these parts. */
function fileOf(parts: readonly Uint8Array[]): Uint8Array {
  const length = parts.reduce((sum, part) => sum + part.length, 4);
  const file = new Uint8Array(HEAD + length);
  file.set([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
  new DataView(file.buffer).setUint32(4, length, true);
  let at = HEAD + 4;
  for (const part of parts) {
    file.set(part, at);
    at += part.length;
  }
  return file;
}

/** What is said of a file whose opacity is in a part of its own. */
function extended(width: number, height: number): Uint8Array {
  const [across, down] = [width - 1, height - 1];
  const size = [across, across >> 8, across >> 16, down, down >> 8, down >> 16];
  return Uint8Array.from([0x56, 0x50, 0x38, 0x58, 10, 0, 0, 0, 0x10, 0, 0, 0, ...size]);
}

/** The one picture that there is in these parts. */
function pictureOf(parts: Iterable<Part>): Pick<WebpPicture, "width" | "height" | "hasOpacity" | "file"> {
  let opacity: Uint8Array | undefined;
  for (const part of parts) {
    if (part.name === OPACITY) {
      opacity = part.whole;
    } else if (part.name === "VP8 " || part.name === "VP8L") {
      const { width, height, hasOpacity } = pictureIn(part);
      const isApart = opacity !== undefined && part.name === "VP8 ";
      const own = isApart ? [extended(width, height), opacity as Uint8Array, part.whole] : [part.whole];
      return { width, height, hasOpacity: hasOpacity || isApart, file: fileOf(own) };
    }
  }
  throw new Error(DAMAGED);
}

/** One frame of a moving picture. */
function frameOf(body: Uint8Array): WebpPicture {
  if (body.length < 16) {
    throw new Error(DAMAGED);
  }
  const flags = body[15] as number;
  const picture = pictureOf(partsOf(body.subarray(16)));
  if (three(body, 6) + 1 !== picture.width || three(body, 9) + 1 !== picture.height) {
    throw new Error(DAMAGED);
  }
  return {
    ...picture,
    left: three(body, 0) * 2,
    top: three(body, 3) * 2,
    delay: three(body, 12) / 1000,
    isBlended: (flags & 2) === 0,
    isCleared: (flags & 1) === 1,
  };
}

/**
 * What a file holds, without decoding any of its pictures.
 *
 * @param most The most frames to look for: there is one more in what comes back when it has more.
 */
export function readWebp(data: Uint8Array, most: number): Webp {
  const length = lengthAt(data, 4) + HEAD;
  if (!(length <= data.length)) {
    throw new Error(TRUNCATED);
  }
  const inside = data.subarray(HEAD + 4, length);
  const alone = { left: 0, top: 0, delay: 0, isBlended: false, isCleared: false };
  const { value: first } = partsOf(inside).next();
  if (first?.name !== "VP8X") {
    const picture = pictureOf(first === undefined ? [] : [first]);
    return { width: picture.width, height: picture.height, pictures: [{ ...picture, ...alone }] };
  }
  if (first.body.length < 10) {
    throw new Error(DAMAGED);
  }
  const [width, height] = [three(first.body, 4) + 1, three(first.body, 7) + 1];
  if (((first.body[0] as number) & 2) === 0) {
    const picture = pictureOf(partsOf(inside));
    if (picture.width !== width || picture.height !== height) {
      throw new Error(DAMAGED);
    }
    return { width, height, pictures: [{ ...picture, ...alone }] };
  }
  const pictures: WebpPicture[] = [];
  for (const { name, body } of partsOf(inside)) {
    if (name === "ANMF" && pictures.length <= most) {
      pictures.push(frameOf(body));
    }
  }
  return { width, height, pictures };
}

/** Lay the pixel at `from` over the one at `to`. */
function blend(source: Uint8Array, from: number, target: Uint8Array, to: number): void {
  const opacity = source[from + 3] as number;
  if (opacity === 0) {
    return;
  }
  // Whole numbers in place of a division by 255, as libwebp has them.
  const below = ((target[to + 3] as number) * (256 - opacity)) >> 8;
  const together = opacity + below;
  const scale = Math.floor(2 ** 24 / together);
  for (let i = 0; i < 3; i += 1) {
    const mixed = (source[from + i] as number) * opacity + (target[to + i] as number) * below;
    target[to + i] = Math.floor((mixed * scale) / 2 ** 24);
  }
  target[to + 3] = together;
}

const decoded = (decode: Decode, { file, width, height }: WebpPicture): Pixels => {
  const picture = decode(file);
  if (picture.width !== width || picture.height !== height) {
    throw new Error(DAMAGED);
  }
  return picture;
};

/** The screen after each picture. It is the same one each time, and changes with the next. */
export async function* webpScreens(
  { width, height, pictures }: Webp,
  load: LoadCodec | undefined,
  pause: Pause,
): AsyncGenerator<Pixels> {
  const decode = await startCodec("webp", load, DAMAGED);
  const screen: Pixels = { width, height, data: new Uint8Array(width * height * 4) };
  const isWhole = (picture: WebpPicture) => picture.width === width && picture.height === height;
  let before: WebpPicture | undefined;
  /** Whether nothing of what was there before the last picture was left. */
  let isFresh = true;
  for (const picture of pictures) {
    await pause();
    const { left, top } = picture;
    const { data } = decoded(decode, picture);
    if (before?.isCleared) {
      for (let y = before.top; y < before.top + before.height; y += 1) {
        screen.data.fill(0, (y * width + before.left) * 4, (y * width + before.left + before.width) * 4);
      }
    }
    isFresh =
      before === undefined ||
      ((!picture.hasOpacity || !picture.isBlended) && isWhole(picture)) ||
      (before.isCleared && (isWhole(before) || isFresh));
    if (isFresh) {
      screen.data.fill(0);
    }
    /** Where it lies on what was just emptied there is nothing to blend with. */
    const isEmptied = (x: number, y: number) =>
      before?.isCleared === true &&
      x >= before.left &&
      x < before.left + before.width &&
      y >= before.top &&
      y < before.top + before.height;
    for (let y = 0; y < picture.height; y += 1) {
      await pause();
      const row = data.subarray(y * picture.width * 4, (y + 1) * picture.width * 4);
      const start = ((top + y) * width + left) * 4;
      if (isFresh || !picture.isBlended) {
        screen.data.set(row, start);
        continue;
      }
      for (let x = 0; x < picture.width; x += 1) {
        const at = x * 4;
        if (row[at + 3] === 255 || isEmptied(left + x, top + y)) {
          screen.data.set(row.subarray(at, at + 4), start + at);
        } else {
          blend(row, at, screen.data, start + at);
        }
      }
    }
    yield screen;
    before = picture;
  }
}
