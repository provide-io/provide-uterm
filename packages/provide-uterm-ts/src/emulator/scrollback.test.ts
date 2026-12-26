//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The rows a terminal would keep in its scrollback, handed over as they leave the screen. */

import { expect, it } from "vitest";
import { TerminalEmulator } from "./index.ts";

function watched(cols: number, rows: number) {
  const emulator = new TerminalEmulator({ cols, rows, receiveEncoding: "utf-8" });
  const handed: string[] = [];
  emulator.setScrollbackSink((row) => handed.push(row));
  return { emulator, handed, print: (text: string) => emulator.process(new TextEncoder().encode(text)) };
}

it.each([
  ["oldest first, without trailing blanks", 10, 3, "one  \r\ntwo\r\nthree\r\nfour\r\nfive", ["one", "two"]],
  ["none for a line feed above the bottom row", 10, 3, "one\r\ntwo\r\n", []],
  ["the top row when a line wraps at the bottom", 4, 2, "top\r\nabcdef", ["top"]],
  ["none of the alternate screen 47", 10, 3, "\x1b[?47ha\r\nb\r\nc\r\nd", []],
  ["none of the alternate screen 1047", 10, 3, "\x1b[?1047ha\r\nb\r\nc\r\nd", []],
  ["none of the alternate screen 1049", 10, 3, "\x1b[?1049ha\r\nb\r\nc\r\nd", []],
  ["those after the alternate screen was left", 10, 2, "\x1b[?1049ha\r\nb\r\nc\x1b[?1049l\r\nd", ["b"]],
  ["none while one of two alternate modes is on", 10, 1, "\x1b[?47h\x1b[?1049h\x1b[?1049la\r\nb", []],
  ["those after a full reset left it", 10, 1, "\x1b[?1049h\x1bca\r\nb", ["a"]],
  ["those of a mode that is no private one", 10, 1, "\x1b[47ha\r\nb", ["a"]],
  ["the top row of a region that starts at the top", 10, 4, "\x1b[1;3rA\r\nB\r\nC\r\nD", ["A"]],
  ["none of a region lower down", 10, 4, "title\x1b[2;4r\x1b[2;1HA\r\nB\r\nC\r\nD", []],
  ["a wide character as it displays", 6, 1, "中文\r\n", ["中文"]],
])("hands over %s", (_what, cols, rows, output, want) => {
  const { handed, print } = watched(cols, rows);
  print(output);
  expect(handed).toEqual(want);
});

it("goes on after a reset, and stops when told", () => {
  const { emulator, handed, print } = watched(10, 2);
  emulator.reset();
  print("a\r\nb\r\n");
  expect(handed).toEqual(["a"]);
  emulator.setScrollbackSink(undefined);
  print("c\r\n");
  expect(handed).toEqual(["a"]);
  expect(emulator.getSnapshot().screen).toBe(`c${" ".repeat(9)}\n${" ".repeat(10)}`);
});
