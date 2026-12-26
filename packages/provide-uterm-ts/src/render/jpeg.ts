//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading a JPEG: what it says of itself, before the decoder sees it.
 *
 * The decoder believes what a file says, and draws half a picture without a
 * word. So its size, its scans and its end are looked for here.
 */

import { type LoadCodec, startCodec } from "./codecs.ts";
import type { Pixels } from "./resample.ts";

const DAMAGED = "damaged JPEG";
const TRUNCATED = "truncated JPEG";

const START_OF_SCAN = 0xda;
const END = 0xd9;
/** Between 0xC0 and 0xCF a marker begins the picture and tells its size, except for these. */
const OTHER = [0xc4, 0xc8, 0xcc];

/** What a file says of its picture. */
export interface Jpeg {
  width: number;
  height: number;
  /** How often the decoder goes over it. */
  scans: number;
}

/** Whether these are the bytes of a JPEG. */
export function isJpeg(data: Uint8Array): boolean {
  return data[0] === 0xff && data[1] === 0xd8 && data[2] === 0xff;
}

/** Where the next marker is: 0xFF and neither 0, which stands for that byte itself, nor a restart, nor more 0xFF. */
function markerFrom(data: Uint8Array, from: number): number {
  for (let at = data.indexOf(0xff, from); at !== -1 && at + 1 < data.length; at = data.indexOf(0xff, at + 1)) {
    const kind = data[at + 1] as number;
    if (kind !== 0 && kind !== 0xff && !(kind >= 0xd0 && kind <= 0xd7)) {
      return at;
    }
  }
  throw new Error(TRUNCATED);
}

/** What a file says of itself, without decoding it. */
export function readJpeg(data: Uint8Array): Jpeg {
  const two = (at: number) => (data[at] as number) * 256 + (data[at + 1] as number);
  let size: { width: number; height: number } | undefined;
  let scans = 0;
  for (let at = markerFrom(data, 2); data[at + 1] !== END; ) {
    const kind = data[at + 1] as number;
    // What follows has a length, which counts itself.
    if (at + 4 > data.length || at + 2 + two(at + 2) > data.length) {
      throw new Error(TRUNCATED);
    }
    if (kind === START_OF_SCAN) {
      scans += 1;
    } else if (kind >= 0xc0 && kind <= 0xcf && !OTHER.includes(kind)) {
      if (size !== undefined || two(at + 2) < 8) {
        throw new Error(DAMAGED);
      }
      if (data[at + 9] === 4) {
        throw new Error("a JPEG with CMYK colours is not read");
      }
      size = { height: two(at + 5), width: two(at + 7) };
    }
    at = markerFrom(data, at + 2 + Math.max(two(at + 2), 2));
  }
  if (size === undefined || scans === 0) {
    throw new Error(DAMAGED);
  }
  return { ...size, scans };
}

/** The picture. */
export async function* jpegScreens(
  data: Uint8Array,
  { width, height }: Jpeg,
  load: LoadCodec | undefined,
): AsyncGenerator<Pixels> {
  const decode = await startCodec("jpeg", load, DAMAGED);
  const picture = decode(data);
  if (picture.width !== width || picture.height !== height) {
    throw new Error(DAMAGED);
  }
  yield picture;
}
