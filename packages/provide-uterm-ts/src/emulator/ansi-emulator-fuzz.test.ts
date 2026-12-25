//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Replay of the shared ANSI and emulator corpus,
 * `conformance/fuzz/ansi_emulator_fuzz.json`, which CPython generates.
 *
 * The `hostile` family is output that grows state: saved cursors, OSC text,
 * control-sequence parameters and piles of combining marks, each at and past
 * its cap (`src/vt/limits.ts`).
 */

import { describe, expect, it } from "vitest";
import { normalizeColors, upgradeTo256, upgradeToTruecolor } from "../ansi/index.ts";
import { loadConformance } from "../testing/golden.ts";
import { TerminalEmulator } from "./index.ts";

/** What the reference shows after one way of feeding a stream. */
interface Drive {
  screen_b64: string;
  cursor: { x: number; y: number };
  cols: number;
  rows: number;
  cursor_at_end: boolean;
  has_trailing_space: boolean;
  ansi_screen_b64: string;
}

interface EmulatorCase {
  id: string;
  chunks_b64: string[];
  receive_encoding?: string;
  chunked: Drive;
  single: Drive;
}

interface TransformCase {
  id: string;
  in_b64: string;
  out_b64: string;
}

interface Corpus {
  schema: string;
  geometry: { cols: number; rows: number };
  counts: Record<string, number>;
  normalize: TransformCase[];
  upgrade_256: TransformCase[];
  upgrade_truecolor: TransformCase[];
  emulator: EmulatorCase[];
  regressions: EmulatorCase[];
  hostile: EmulatorCase[];
}

const corpus = loadConformance<Corpus>("fuzz/ansi_emulator_fuzz.json");

/** The sizes, pinned here as well: a replay of nothing would pass. */
const COUNTS = {
  normalize: 112,
  upgrade_256: 96,
  upgrade_truecolor: 96,
  emulator: 128,
  hostile: 41,
  regressions: 3,
} as const;

const TRANSFORMS = {
  normalize: normalizeColors,
  upgrade_256: upgradeTo256,
  upgrade_truecolor: upgradeToTruecolor,
} as const;

function toBase64(text: string): string {
  return Buffer.from(text, "utf-8").toString("base64");
}

/** The screen after feeding `chunks`, in the shape the corpus records. */
function drive(chunks: Uint8Array[], receiveEncoding: string): Drive {
  const emulator = new TerminalEmulator({ ...corpus.geometry, receiveEncoding });
  for (const chunk of chunks) {
    emulator.process(chunk);
  }
  const { screen, cursor, cols, rows, cursor_at_end, has_trailing_space } = emulator.getSnapshot();
  return {
    screen_b64: toBase64(screen),
    cursor,
    cols,
    rows,
    cursor_at_end,
    has_trailing_space,
    ansi_screen_b64: toBase64(emulator.ansiScreen()),
  };
}

describe("the shared ANSI and emulator corpus", () => {
  it("is the schema and the size this replay knows", () => {
    expect(corpus.schema).toBe("provide-uterm/ansi-emulator-fuzz/1");
    expect(corpus.counts).toStrictEqual(COUNTS);
    for (const family of Object.keys(COUNTS) as Array<keyof typeof COUNTS>) {
      expect(corpus[family]).toHaveLength(COUNTS[family]);
    }
  });

  describe.each(["normalize", "upgrade_256", "upgrade_truecolor"] as const)("%s", (family) => {
    it.each(corpus[family])("$id", ({ in_b64, out_b64 }) => {
      expect(toBase64(TRANSFORMS[family](Buffer.from(in_b64, "base64").toString("utf-8")))).toBe(out_b64);
    });
  });

  describe.each(["emulator", "regressions", "hostile"] as const)("%s", (family) => {
    it.each(corpus[family])("$id", ({ chunks_b64, receive_encoding, chunked, single }) => {
      const chunks = chunks_b64.map((chunk) => Buffer.from(chunk, "base64"));
      const encoding = receive_encoding ?? "cp437";
      expect(drive(chunks, encoding)).toStrictEqual(chunked);
      expect(drive([Buffer.concat(chunks)], encoding)).toStrictEqual(single);
    });
  });
});
