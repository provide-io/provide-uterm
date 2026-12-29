//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { LineBuffer, MAX_LINE } from "./index.ts";

/** What is echoed, the lines that are complete, and the one that is not. */
function typed(...parts: string[]) {
  const buffer = new LineBuffer();
  for (const part of parts) {
    buffer.feed(part);
  }
  return [buffer.takeEcho(), buffer.takeCompleted(), buffer.currentLine()];
}

describe("what is typed", () => {
  it.each<[string, string[], string, string[], string]>([
    ["letters", ["he", "lp"], "help", [], "help"],
    ["Enter", ["help\rx"], "help\r\nx", ["help"], "x"],
    ["a newline", ["a\nb"], "a\r\nb", ["a"], "b"],
    ["both, as one", ["a\r\nb"], "a\r\nb", ["a"], "b"],
    ["both, in two parts, as two", ["a\r", "\nb"], "a\r\n\r\nb", ["a", ""], "b"],
    ["DEL", ["ab\x7fc"], "ab\b \bc", [], "ac"],
    ["BS", ["ab\bc"], "ab\b \bc", [], "ac"],
    ["DEL with nothing there", ["\x7fa"], "a", [], "a"],
    ["DEL after a character of two units", ["a\u{1f600}\x7f"], "a\u{1f600}\b \b", [], "a"],
    ["Ctrl+C", ["ab\x03c"], "ab^C\r\nc", ["\x03"], "c"],
    ["Ctrl+D", ["\x04"], "\r\n", ["\x04"], ""],
    ["Ctrl+D after something", ["ab\x04"], "ab\r\n", ["ab"], ""],
    ["a tab", ["a\tb"], "a\tb", [], "a\tb"],
    ["other control characters", ["a\x01\x00\x1fb"], "ab", [], "ab"],
    ["an arrow", ["a\x1b[Ab"], "ab", [], "ab"],
    ["a key with numbers", ["a\x1b[15;2~b"], "ab", [], "ab"],
    ["a sequence that is not whole", ["a\x1b[1"], "a", [], "a"],
    ["a sequence with an end that is none", ["\x1b[1\x7fa"], "a", [], "a"],
    ["F1", ["a\x1bOPb"], "ab", [], "ab"],
    ["F1, not whole", ["a\x1bO"], "a", [], "a"],
    ["Escape alone", ["a\x1bb"], "ab", [], "ab"],
  ])("%s", (_name, parts, echo, completed, current) => {
    expect(typed(...parts)).toEqual([echo, completed, current]);
  });

  it("is taken and echoed up to the longest line", () => {
    const [echo, completed] = typed(`${"x".repeat(MAX_LINE)}yz\r`);
    expect(echo).toBe(`${"x".repeat(MAX_LINE)}\r\n`);
    expect(completed).toEqual(["x".repeat(MAX_LINE)]);
  });

  it("is handed out once, and is forgotten when it is cleared", () => {
    const buffer = new LineBuffer();
    buffer.feed("a\rb");
    expect([buffer.takeEcho(), buffer.takeEcho()]).toEqual(["a\r\nb", ""]);
    expect([buffer.takeCompleted(), buffer.takeCompleted()]).toEqual([["a"], []]);
    buffer.feed("c");
    buffer.clear();
    expect([buffer.takeEcho(), buffer.currentLine()]).toEqual(["", ""]);
  });
});
