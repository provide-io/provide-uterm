//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { Screen, Stream } from "./index.ts";

/*
 * Terminal output is untrusted, so nothing it sends may grow state without
 * bound. pyte, the reference, has no such caps; the numbers are the Go port's
 * (packages/provide-uterm-go/vt/limits.go).
 */

const MAX_SAVEPOINTS = 1024;
const MAX_CSI_PARAMS = 4096;
const MAX_COMBINING_BYTES = 256;

/** A screen fed `chunks`, and the stream that fed it. */
function drive(cols: number, rows: number, ...chunks: string[]): { screen: Screen; stream: Stream } {
  const screen = new Screen(cols, rows);
  const stream = new Stream(screen);
  for (const chunk of chunks) {
    stream.feed(chunk);
  }
  return { screen, stream };
}

describe("state that terminal output can grow", () => {
  it("keeps the newest saved cursors and drops the oldest", () => {
    const { screen, stream } = drive(
      80,
      24,
      "\x1b[1;5H\x1b7", // the oldest, dropped
      `\x1b[1;2H${"\x1b7".repeat(MAX_SAVEPOINTS - 1)}`,
      "\x1b[1;3H\x1b7", // the newest
    );
    stream.feed("\x1b8");
    expect(screen.cursor.x).toBe(2);
    stream.feed("\x1b8".repeat(MAX_SAVEPOINTS - 1));
    expect(screen.cursor.x).toBe(1);
    // Nothing is left, so this one goes home rather than to column 5.
    stream.feed("\x1b8");
    expect(screen.cursor.x).toBe(0);
  });

  it("stops collecting parameters past the cap and still ends the sequence", () => {
    // The bold lands inside the cap and the italics after it.
    const filler = "1;".repeat(MAX_CSI_PARAMS - 1);
    const { screen } = drive(80, 24, `\x1b[${filler}4;3mok`);
    expect(screen.peek(0, 0)).toMatchObject({ data: "o", bold: true, underscore: true, italics: false });
    expect(screen.display[0]?.trimEnd()).toBe("ok");
  });

  it("reads a parameter of any length without storing it", () => {
    // pyte reads min(int(digits), 9999).
    const { screen } = drive(80, 24, `\x1b[1;${"0".repeat(100_000)}7Hx`, `\x1b[2;${"9".repeat(100_000)}Hy`);
    expect(screen.peek(0, 6)?.data).toBe("x");
    expect(screen.peek(1, 79)?.data).toBe("y");
  });

  it("still gives no value to a parameter that opens with a marker", () => {
    // xterm reads ESC [ > 4 ; 2 m as modifyOtherKeys, not as an underline.
    const { screen } = drive(80, 24, "\x1b[>4;2mx\x1b[4>9my");
    expect(screen.peek(0, 0)).toMatchObject({ data: "x", underscore: false });
    expect(screen.peek(0, 1)).toMatchObject({ data: "y", underscore: true });
  });

  it("caps the marks piled on one cell", () => {
    const mark = "\u0315"; // two bytes, and it never composes
    const { screen, stream } = drive(3, 2, `a${mark.repeat(MAX_COMBINING_BYTES)}`);
    const full = mark.repeat(MAX_COMBINING_BYTES / 2);
    expect(screen.peek(0, 0)?.data).toBe(`a${full}`);
    // The same holds for the last cell of the row above, reached from column 0.
    stream.feed(`\x1b[1;3Hz\x1b[2;1H${mark.repeat(MAX_COMBINING_BYTES)}`);
    expect(screen.peek(0, 2)?.data).toBe(`z${full}`);
  });

  it("measures the marks and not the character they sit on", () => {
    const wide = "\u4f60";
    const { screen } = drive(4, 1, `${wide}\x1b[1;2H${"\u0315".repeat(200)}`);
    expect(screen.peek(0, 0)?.data).toBe(`${wide}${"\u0315".repeat(128)}`);
  });

  it("counts an astral character as one, and starts an empty cell from nothing", () => {
    // U+1D11E takes one column. The second cell of a wide character is empty.
    const { screen, stream } = drive(4, 1, `\u{1d11e}${"\u0315".repeat(200)}`);
    expect(screen.peek(0, 0)?.data).toBe(`\u{1d11e}${"\u0315".repeat(128)}`);
    stream.feed("\x1b[1;1H\u4f60\u0315");
    expect(screen.peek(0, 1)?.data).toBe("\u0315");
  });

  it("discards the text of an OSC string, however long", () => {
    const { screen } = drive(80, 24, "\x1b]2;", ...Array.from({ length: 64 }, () => "a".repeat(65_536)), "\x07ok");
    expect(screen.display[0]?.trimEnd()).toBe("ok");
    expect(JSON.stringify(screen.display)).not.toContain("a");
  });
});
