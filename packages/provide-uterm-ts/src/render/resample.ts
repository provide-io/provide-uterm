//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Scaling a picture with Lanczos' filter, pixel for pixel as Pillow does it.
 *
 * Port of Pillow's `Resample.c` for eight-bit channels: weights are fixed-point
 * numbers, the rows are scaled first and the columns after, and colours are
 * scaled multiplied by their opacity, so that a pixel nobody sees does not
 * colour its neighbours.
 */

import type { Pause } from "./pauses.ts";

/** A picture: red, green, blue and opacity of each pixel, row by row. */
export interface Pixels {
  width: number;
  height: number;
  data: Uint8Array;
}

/** How far the filter reaches, in pixels of the smaller picture. */
const REACH = 3;
/** The bits of a weight below one. */
const PRECISION = 2 ** 22;

function sinc(x: number): number {
  return x === 0 ? 1 : Math.sin(x * Math.PI) / (x * Math.PI);
}

/** The filter, up to {@link REACH}. Nobody asks for what is beyond, where it is nothing. */
function lanczos(x: number): number {
  return sinc(x) * sinc(x / REACH);
}

/** Which pixels a new one is made of, and how much of each. */
interface Mix {
  first: number;
  weights: number[];
}

function mixes(from: number, to: number): Mix[] {
  const scale = from / to;
  const stretch = Math.max(scale, 1);
  const reach = REACH * stretch;
  return Array.from({ length: to }, (_value, index) => {
    const center = (index + 0.5) * scale;
    const first = Math.max(Math.trunc(center - reach + 0.5), 0);
    const end = Math.min(Math.trunc(center + reach + 0.5), from);
    const parts = Array.from({ length: end - first }, (_part, i) => lanczos((i + first - center + 0.5) / stretch));
    const whole = parts.reduce((sum, part) => sum + part, 0);
    const weights = parts.map((part) => {
      const weight = (part / whole) * PRECISION;
      return Math.trunc(weight + Math.sign(weight) / 2);
    });
    return { first, weights };
  });
}

/** Mix pixels that lie `step` bytes apart, and put the result at `target`. */
function mix(data: Uint8Array, start: number, step: number, weights: number[], out: Uint8Array, target: number): void {
  for (let channel = 0; channel < 4; channel += 1) {
    let sum = PRECISION / 2;
    let at = start + channel;
    for (const weight of weights) {
      sum += (data[at] as number) * weight;
      at += step;
    }
    out[target + channel] = Math.min(Math.max(Math.floor(sum / PRECISION), 0), 255);
  }
}

async function scaleRows({ width, height, data }: Pixels, to: number, pause: Pause): Promise<Pixels> {
  const out = new Uint8Array(to * height * 4);
  const columns = mixes(width, to);
  for (let y = 0; y < height; y += 1) {
    await pause();
    for (const [x, { first, weights }] of columns.entries()) {
      mix(data, (y * width + first) * 4, 4, weights, out, (y * to + x) * 4);
    }
  }
  return { width: to, height, data: out };
}

async function scaleColumns({ width, height, data }: Pixels, to: number, pause: Pause): Promise<Pixels> {
  const out = new Uint8Array(width * to * 4);
  for (const [y, { first, weights }] of mixes(height, to).entries()) {
    await pause();
    for (let x = 0; x < width; x += 1) {
      mix(data, (first * width + x) * 4, width * 4, weights, out, (y * width + x) * 4);
    }
  }
  return { width, height: to, data: out };
}

/** The same pixels with other colours. */
async function recolored(
  { width, height, data }: Pixels,
  color: (value: number, opacity: number) => number,
  pause: Pause,
): Promise<Pixels> {
  const out = new Uint8Array(data);
  for (let at = 0; at < data.length; at += 4) {
    if (at % (width * 4) === 0) {
      await pause();
    }
    const opacity = data[at + 3] as number;
    for (let channel = at; channel < at + 3; channel += 1) {
      out[channel] = color(data[channel] as number, opacity);
    }
  }
  return { width, height, data: out };
}

/** `value * opacity / 255`, rounded without a division. */
function weakened(value: number, opacity: number): number {
  const product = value * opacity + 128;
  return ((product >> 8) + product) >> 8;
}

function restored(value: number, opacity: number): number {
  return opacity === 0 ? value : Math.min(Math.trunc((255 * value) / opacity), 255);
}

/** Scale a picture to another size. */
export async function resample(picture: Pixels, width: number, height: number, pause: Pause): Promise<Pixels> {
  if (picture.width === width && picture.height === height) {
    return picture;
  }
  let scaled = await recolored(picture, weakened, pause);
  const wide = async () => {
    scaled = width === scaled.width ? scaled : await scaleRows(scaled, width, pause);
  };
  const high = async () => {
    scaled = height === scaled.height ? scaled : await scaleColumns(scaled, height, pause);
  };
  // The colours in between are whole numbers, so the order is seen in what comes out.
  const lost = picture.height - height;
  const isHighFirst = lost > Math.max(0, (picture.width - width) * 2);
  for (const scale of isHighFirst ? [high, wide] : [wide, high]) {
    await scale();
  }
  return recolored(scaled, restored, pause);
}
