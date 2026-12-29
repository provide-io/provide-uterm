//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { createHash } from "node:crypto";
import { expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { encodePngData } from "./png-data.ts";

interface Sample {
  name: string;
  kind: "zeros" | "runs" | "noise" | "sparse";
  seed: number;
  size: number;
  raw_sha256?: string;
  sha256: string;
  length: number;
}

// Generate the same inputs as gen_zlibrle_golden.py, including runs at
// zlib's minimum and maximum match lengths and data spanning many blocks.
function input({ kind, seed, size }: Sample): Uint8Array {
  const data = new Uint8Array(size);
  if (kind === "zeros") return data;
  const runs = [1, 2, 3, 4, 5, 257, 258, 259, 260, 7, 128];
  let state = seed;
  let offset = 0;
  let run = 0;
  while (offset < size) {
    state = (Math.imul(1103515245, state) + 12345) & 0x7fffffff;
    const value = (state >>> 16) & 255;
    if (kind === "noise") {
      data[offset++] = value;
    } else if (kind === "sparse" && value % 2 === 1) {
      offset += value * 4 + 3;
    } else {
      const length = kind === "runs" ? (runs[run++ % runs.length] as number) : 2;
      data.fill(value, offset, offset + length);
      offset += length;
    }
  }
  return data;
}

const digest = (data: Uint8Array) => createHash("sha256").update(data).digest("hex");

it.each(loadGolden<{ cases: Sample[] }>("zlibrle_golden.json").cases)("matches the PNG payload for $name", (sample) => {
  const raw = input(sample);
  if (sample.raw_sha256) expect(digest(raw)).toBe(sample.raw_sha256);
  const encoded = encodePngData(raw);
  expect(encoded).toHaveLength(sample.length);
  expect(digest(encoded)).toBe(sample.sha256);
});
