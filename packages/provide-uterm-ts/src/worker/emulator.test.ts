//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { TerminalEmulator } from "../emulator/index.ts";
import { loadSpec } from "../testing/golden.ts";

const spec = loadSpec<{
  controls: { name: string; input: string; text: string; x: number; y: number }[];
  queries: { input: string; reply: string }[];
  modes: { name: string; set: string; reset: string }[];
}>("worker_emulator.json");

function interactive(onReply?: (response: string) => void) {
  const options = { interactive: true, receiveEncoding: "utf-8", cols: 32, rows: 5, onReply };
  return new TerminalEmulator(options);
}

it.each(spec.controls)("control $name stays offscreen at each split", ({ input, text, x, y }) => {
  const bytes = Buffer.from(input);
  for (let i = 0; i <= bytes.length; i++) {
    const vt = interactive();
    vt.process(bytes.subarray(0, i));
    vt.process(bytes.subarray(i));
    const snapshot = vt.getSnapshot();
    expect({ text: snapshot.screen.trim(), ...snapshot.cursor }).toEqual({ text, x, y });
  }
});

it.each(spec.queries)("query $input returns only its prescribed reply", ({ input, reply }) => {
  const bytes = Buffer.from(input);
  for (let split = 0; split <= bytes.length; split++) {
    let result = "";
    const vt = interactive((response) => {
      result += response;
    });
    vt.process(Buffer.from("\x1b[2;3H"));
    const output = vt.process(bytes.subarray(0, split)) + vt.process(bytes.subarray(split));
    expect({ result, output, cursor: vt.getSnapshot().cursor }).toEqual({
      result: reply,
      output: "",
      cursor: { x: 2, y: 1 },
    });
  }
});

it.each(spec.modes)("mode $name survives repaint until reset", ({ name, set, reset }) => {
  const expected = name === "keyboard" ? "\x1b[=1u" : name === "indexed" ? "38;5;131m" : set;
  const bytes = Buffer.from(set);
  for (let split = 0; split <= bytes.length; split++) {
    const vt = interactive();
    const live = vt.process(bytes.subarray(0, split)) + vt.process(bytes.subarray(split));
    if (name === "keyboard") expect(live).toBe(expected);
    expect(vt.ansiRepaint()).toContain(expected);
    for (const b of Buffer.from(reset)) vt.process(Buffer.from([b]));
    expect(vt.ansiRepaint()).not.toContain(expected);
  }
});

it("drops an unterminated control string in constant space and resumes after a split terminator", () => {
  const vt = interactive();
  vt.process(Buffer.from("A\x1bP"));
  for (let i = 0; i < 8; i++) vt.process(Buffer.alloc(65536, 65));
  vt.process(Buffer.from("\x1b"));
  vt.process(Buffer.from("\\B"));
  expect(vt.getSnapshot().screen.trim()).toBe("AB");
});

it("does not generate a response inside a cancelled sequence, or leave a partial query after reset", () => {
  let replies = "";
  const vt = interactive((text) => {
    replies += text;
  });
  expect(vt.process(Buffer.from("ok\x1b[?1;2$p\x1b[18t\x1b[>0q\x1b[0;5;1n\x1b[6\x18n\x1b[6"))).toBe("okn");
  vt.reset();
  expect(vt.process(Buffer.from("n"))).toBe("n");
  expect(replies).toBe("");
});

it("tracks nested keyboard flags and suppresses stack operations on repeated paints", () => {
  const vt = interactive();
  const write = (bytes: string) => vt.process(Buffer.from(bytes));
  expect(write("\x1b[>1u\x1b[>2u\x1b[=4;2u")).toBe("\x1b[=1u\x1b[=2u\x1b[=6u");
  expect(write("\x1b[=2;3u")).toBe("\x1b[=4u");
  expect(write("\x1b[<u")).toBe("\x1b[=1u");
  expect(vt.ansiRepaint()).toContain("\x1b[=1u");
  expect(vt.ansiRepaint()).not.toContain("\x1b[>");
  expect(write("\x1b[<u")).toBe("\x1b[=0u");
});

it("retains indexed pens, real RGB, and no fake SGR attributes from modifyOtherKeys", () => {
  const vt = interactive();
  vt.process(Buffer.from("\x1b[38;5;131;48;5;2mA\x1b[0m\x1b[38;2;175;95;95mB\x1b[0m\x1b[>4;2mC"));
  expect(vt.ansiRepaint()).toContain("38;5;131;48;5;2mA");
  expect(vt.ansiRepaint()).toContain("38;2;175;95;95mB");
  expect(vt.ansiRepaint()).not.toContain("4mC");
});

it("frames C1 UTF-8 controls, charsets and a bounded oversized CSI", () => {
  const vt = interactive();
  const bytes = Buffer.from(
    "A\x90ignored\x9cB\x9d11;?\x07\x9b6n\x1b[\x01h\x1b[" + "1".repeat(2048) + "m\x1b(B\x1b7C\x1b8Z",
  );
  let live = "";
  for (const b of bytes) live += vt.process(Buffer.from([b]));
  expect(live).toBe("AB\x1b(B\x1b7C\x1b8Z");
  expect(vt.getSnapshot().screen.trim()).toBe("ABZ");
});

it("clamps CPR at the right edge and respects the scrolling origin", () => {
  const replies: string[] = [];
  const vt = interactive((reply) => replies.push(reply));
  vt.process(Buffer.from("\x1b[2;4r\x1b[?6h\x1b[2;32HX\x1b[6n"));
  expect(replies).toEqual(["\x1b[2;32R"]);
});

it("bounds the keyboard stack and rejects unknown flags", () => {
  const vt = interactive();
  const write = (seq: string) => vt.process(Buffer.from(seq));
  write("\x1b[>1u".repeat(34));
  expect(write("\x1b[<31u\x1b[<2u")).toBe("\x1b[=1u\x1b[=0u");
  expect(write("\x1b[>32u\x1b[=32u\x1b[>4;9m")).toBe("");
  expect(write("\x1b[>4m")).toBe("\x1b[>4;0m");
});
