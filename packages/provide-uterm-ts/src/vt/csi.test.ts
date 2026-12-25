//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { Screen, Stream } from "./index.ts";
import { MAX_CSI_PARAM } from "./limits.ts";

/** Display, cursor column, cursor row, hidden, underlined cells. */
type State = [string, number, number, boolean, number[][]];

const golden = loadGolden<{
  cols: number;
  rows: number;
  escapes: Array<[string, State]>;
  records: Array<[string, State]>;
}>("vt_csi_golden.json");

/** What `testdata/gen_vt_csi_golden.py` records of a screen fed `chunks`. */
function state(chunks: readonly string[]): State {
  const screen = new Screen(golden.cols, golden.rows);
  const stream = new Stream(screen);
  for (const chunk of chunks) {
    stream.feed(chunk);
  }
  const underlined: number[][] = [];
  for (let y = 0; y < golden.rows; y += 1) {
    for (let x = 0; x < golden.cols; x += 1) {
      if (screen.peek(y, x)?.underscore === true) {
        underlined.push([y, x]);
      }
    }
  }
  const display = screen.display.map((row) => row.replace(/ +$/, "")).join("|");
  return [display, screen.cursor.x, screen.cursor.y, screen.cursor.hidden, underlined];
}

describe("the inside of a CSI sequence", () => {
  it("is parsed as the reference parses it", () => {
    expect(golden.records.length).toBeGreaterThan(1000);
    const wrong = golden.records
      .map(([body, want]) => ({ body, want, got: state(["ab\ncd", `\x1b[${body}`, "XYZ"]) }))
      .filter(({ want, got }) => JSON.stringify(got) !== JSON.stringify(want));
    expect(wrong.slice(0, 10)).toStrictEqual([]);
    expect(wrong).toHaveLength(0);
  });

  it("resumes at any character boundary", () => {
    // CAN and SUB are left out: once drawn they stop the run of text they are
    // in, and a run ends with its feed.
    for (const [body, want] of golden.records.filter(([text]) => !/[\x18\x1a]/.test(text))) {
      expect(state(["ab\ncd", ..."\x1b[", ...body, "XYZ"])).toStrictEqual(want);
    }
  });

  it("clamps a parameter a control character interrupts", () => {
    expect(MAX_CSI_PARAM).toBe(9999);
    expect(state([`\x1b[${"9".repeat(400)}\r${"9".repeat(400)}CX`])[1]).toBe(golden.cols);
  });
});

describe("an escape that takes one more character", () => {
  it.each(golden.escapes)("consumes %j as the reference does", (text, want) => {
    expect(state(["ab\ncd", text, "XYZ"])).toStrictEqual(want);
    expect(state(["ab\ncd", ...text, "XYZ"])).toStrictEqual(want);
  });
});
