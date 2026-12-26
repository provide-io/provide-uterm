//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A picture file, made into frames of terminal art.
 *
 * Port of `image_to_ansi_frames` of `provide.uterm.render.image`. It reads PNG,
 * APNG, GIF, BMP and TIFF by itself, and JPEG and WebP with decoders that whoever
 * calls it hands in.
 */

import { bmpScreens, isBmp, readBmp } from "./bmp.ts";
import type { LoadCodec } from "./codecs.ts";
import { gifScreens, isGif, readGif } from "./gif.ts";
import { type ColorMode, renderFrame, SGR_EMITTERS } from "./image.ts";
import { isJpeg, jpegScreens, readJpeg } from "./jpeg.ts";
import { type Pause, pauses } from "./pauses.ts";
import { isPng, type PngPicture, pngScreens, readPng } from "./png.ts";
import { type Pixels, resample } from "./resample.ts";
import { isTiff, readTiff, tiffScreens } from "./tiff.ts";
import { isWebp, readWebp, webpScreens } from "./webp.ts";

/** The largest frame, in characters: more than any terminal shows. */
export const MAX_COLS = 1000;
export const MAX_ROWS = 500;
/** What one animation may take. A picture is one of a single frame. */
export const MAX_FRAMES = 2000;
/** The most pixels of the source, in all frames together. */
export const MAX_PIXELS = 2 ** 28;
/** The most pixels of one frame of it, each of which takes four bytes. */
export const MAX_FRAME_PIXELS = 2 ** 26;
/** How many scans a JPEG has at most when a camera or a picture program writes it. */
const USUAL_SCANS = 16;
/** The most characters written. */
export const MAX_OUTPUT_CHARS = 2 ** 26;

/** The most that a picture may be. */
export interface PictureLimits {
  /** The pixels of one frame, and of all together. */
  framePixels: number;
  pixels: number;
  /** The characters written. */
  outputChars: number;
  /** What is said of one that is more. */
  tooLarge: string;
}

const LIMITS: PictureLimits = {
  framePixels: MAX_FRAME_PIXELS,
  pixels: MAX_PIXELS,
  outputChars: MAX_OUTPUT_CHARS,
  tooLarge: "image is too large",
};

/** How to draw it. */
export interface DrawOptions {
  cols: number;
  rows: number;
  mode: ColorMode;
  /** Gives the decoders of JPEG and WebP. Without it there are none. */
  codec?: LoadCodec | undefined;
  /** For a host with less memory than others. */
  limits?: PictureLimits | undefined;
}

/** What came of it. */
export interface AnsiFrames {
  frames: string[];
  /** The source's frames per second, and 0 for one that does not move. */
  fps: number;
}

/** A screen, and the pictures that are laid on it one after the other. */
interface Screen {
  width: number;
  height: number;
  pictures: readonly { left: number; top: number; width: number; height: number }[];
}

/** What there is to draw, as far as it is known before it is decoded. */
interface Source {
  /** What each frame takes, in pixels. */
  costs: readonly number[];
  /** Seconds between the first frame and the next. */
  delay: number;
  screens(pause: Pause): AsyncGenerator<Pixels>;
}

/** What each frame of a screen takes: nothing without a pixel, and too much with one that lies outside. */
function costsOf({ width, height, pictures }: Screen): number[] {
  const all = width * height;
  return pictures.map((placed) => {
    if (Math.min(all, placed.width * placed.height) === 0) {
      return 0;
    }
    const isOutside = placed.left + placed.width > width || placed.top + placed.height > height;
    return isOutside ? Number.POSITIVE_INFINITY : all;
  });
}

function sourceOf(data: Uint8Array, codec: LoadCodec | undefined): Source {
  // The parts of a file go to the platform, which takes no memory that is shared.
  const own = data as Uint8Array<ArrayBuffer>;
  if (isGif(own)) {
    const gif = readGif(own, MAX_FRAMES);
    const delay = (gif.pictures[0]?.delay ?? 0) / 100;
    return { costs: costsOf(gif), delay, screens: (pause) => gifScreens(gif, pause) };
  }
  if (isPng(own)) {
    const png = readPng(own);
    const { delay } = png.pictures[0] as PngPicture;
    return { costs: costsOf(png), delay, screens: (pause) => pngScreens(png, pause) };
  }
  if (isBmp(own)) {
    const bitmap = readBmp(own);
    return { costs: [bitmap.width * bitmap.height], delay: 0, screens: (pause) => bmpScreens(bitmap, pause) };
  }
  if (isJpeg(own)) {
    const jpeg = readJpeg(own);
    const { width, height, scans } = jpeg;
    return {
      // The decoder does not let others in between, and a scan of no more than a few bytes takes it over all pixels.
      costs: [width * height * Math.max(1, scans / USUAL_SCANS)],
      delay: 0,
      screens: () => jpegScreens(own, jpeg, codec),
    };
  }
  if (isWebp(own)) {
    const webp = readWebp(own, MAX_FRAMES);
    const delay = webp.pictures[0]?.delay ?? 0;
    return { costs: costsOf(webp), delay, screens: (pause) => webpScreens(webp, codec, pause) };
  }
  if (isTiff(own)) {
    // Every page has a size of its own.
    const pages = readTiff(own, MAX_FRAMES);
    return {
      costs: pages.map((page) => Math.max(page.cost, page.width * page.height)),
      delay: 0,
      screens: (pause) => tiffScreens(own, pages, pause),
    };
  }
  throw new Error("it is no PNG, GIF, JPEG, WebP, BMP or TIFF");
}

/** Refuse what is not to be decoded. A file of a few bytes can say that it has more pixels than memory holds. */
function check({ costs }: Source, { framePixels, pixels, tooLarge }: PictureLimits): void {
  if (costs.length === 0 || costs.includes(0)) {
    throw new Error("there is nothing in it");
  }
  if (
    costs.length > MAX_FRAMES ||
    costs.some((cost) => cost > framePixels) ||
    costs.reduce((sum, cost) => sum + cost, 0) > pixels
  ) {
    throw new Error(tooLarge);
  }
}

/**
 * Make a picture file into frames, two rows of pixels to a row of characters.
 *
 * Others get their turn while it works.
 *
 * @throws When it is no picture, or a damaged one, or too large.
 */
export async function imageToAnsiFrames(
  data: Uint8Array,
  { cols, rows, mode, codec, limits = LIMITS }: DrawOptions,
  pause: Pause = pauses(),
): Promise<AnsiFrames> {
  if (!(cols >= 1 && cols <= MAX_COLS && rows >= 1 && rows <= MAX_ROWS)) {
    throw new Error(`size ${cols}x${rows} is outside 1x1 to ${MAX_COLS}x${MAX_ROWS}`);
  }
  const source = sourceOf(data, codec);
  check(source, limits);
  const frames: string[] = [];
  let written = 0;
  for await (const screen of source.screens(pause)) {
    const { data: pixels } = await resample(screen, cols, rows * 2, pause);
    const at = (x: number, y: number) => pixels.subarray((y * cols + x) * 4, (y * cols + x) * 4 + 4);
    const frame = renderFrame(
      (x, y) => at(x, y) as unknown as [number, number, number, number],
      cols,
      rows * 2,
      SGR_EMITTERS[mode],
    );
    frames.push(frame);
    written += frame.length;
    if (written > limits.outputChars) {
      throw new Error(limits.tooLarge);
    }
    await pause();
  }
  return { frames, fps: source.delay > 0 ? 1 / source.delay : 0 };
}
