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
  styles: { input: string; expected: string[]; absent: string[] }[];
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

it.each(spec.styles)("repaints style $input at every split", ({ input, expected, absent }) => {
  const bytes = Buffer.from(input);
  for (let split = 0; split <= bytes.length; split++) {
    const vt = interactive();
    vt.process(bytes.subarray(0, split));
    vt.process(bytes.subarray(split));
    expect(vt.getSnapshot().screen.trim()).toBe("X");
    const paint = vt.ansiRepaint();
    expect(paint).not.toContain("\x1b]8;");
    expect(paint).toContain(`\x1b[${["0", ...expected].join(";")}mX`);
    const codes = /\[([0-9;]+)mX/.exec(paint)?.[1];
    expect(codes).toBeDefined();
    for (const code of absent) expect(codes?.split(";")).not.toContain(code);
  }
});

it("answers current keyboard flags and DEC modes without forwarding queries", () => {
  const replies: string[] = [];
  const vt = interactive((response) => replies.push(response));
  vt.process(Buffer.from("\x1b[>3u\x1b[?1004h\x1b[?25l"));
  expect(vt.process(Buffer.from("\x1b[?u\x1b[?1004$p\x1b[?25$p"))).toBe("");
  expect(replies).toEqual(["\x1b[?3u", "\x1b[?1004;1$y", "\x1b[?25;2$y"]);
});

it("answers only configured colour requests across every split", () => {
  const bytes = Buffer.from("\x1b]10;?\x07\x1b]11;?\x1b\\");
  for (let split = 0; split <= bytes.length; split++) {
    const replies: string[] = [];
    const opts = {
      interactive: true,
      foreground: "#1234AB",
      background: "#0f0102",
      onReply: (text: string) => replies.push(text),
    };
    const vt = new TerminalEmulator(opts);
    expect(vt.process(bytes.subarray(0, split)) + vt.process(bytes.subarray(split))).toBe("");
    expect(replies).toEqual(["\x1b]10;rgb:1212/3434/abab\x1b\\", "\x1b]11;rgb:0f0f/0101/0202\x1b\\"]);
  }
});

it("restores a dim and concealed pen across a page switch, including partial resets", () => {
  const vt = interactive();
  const write = (text: string) => vt.process(Buffer.from(text));
  write("\x1b[1;2;8mA\x1b[?1049hOTHER\x1b[?1049lB\x1b[22mC\x1b[28mD");
  expect(vt.ansiRepaint()).toContain("\x1b[0;1;2;8mAB\x1b[0;8mC\x1b[0mD");
});

it("tracks only supported private modes", () => {
  const replies: string[] = [];
  const vt = interactive((response) => replies.push(response));
  for (const mode of [1, 5, 6, 7, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1047, 1049, 2004]) {
    const prefix = `\x1b[?${mode}`;
    vt.process(Buffer.from(`${prefix}h${prefix}$p${prefix}l${prefix}$p`));
    expect(replies.splice(0)).toEqual([`${prefix};1$y`, `${prefix};2$y`]);
  }
});

it("drops invalid colour and OSC queries, resumes after cancellation and honors ST", () => {
  const replies: string[] = [];
  const vt = new TerminalEmulator({
    interactive: true,
    receiveEncoding: "utf-8",
    background: "#0acDEF",
    onReply: (reply) => replies.push(reply),
  });
  const write = (text: string) => vt.process(Buffer.from(text));
  expect(write("\x1b]11;?\x18\x1b]11;?\x1b[0m\x1b]11;?x\x07\x1b]10;?\x07")).toBe("\x1b[0m");
  expect(replies).toEqual([]);
  expect(write("\x9d11;?\x9c")).toBe("");
  expect(replies).toEqual(["\x1b]11;rgb:0a0a/cdcd/efef\x1b\\"]);
});

it("never promotes unsupported colour subparameters to unrelated attributes", () => {
  const vt = interactive();
  const write = (text: string) => vt.process(Buffer.from(text));
  expect(write("\x1b[38:2::1:2:256m\x1b[4:6m\x1b[5:9m")).toBe("");
  write("\x1b[2;38:5:7;48:2::10:11:12;4:3mX\x1b[0;58;3;8mY");
  expect(vt.ansiRepaint()).toContain("\x1b[0;2;4;38;5;7;48;2;10;11;12mX\x1b[0;8mY");
});

it("queries the keyboard after a stack pop and after a reset", () => {
  const replies: string[] = [];
  const vt = interactive((response) => replies.push(response));
  vt.process(Buffer.from("\x1b[>3u\x1b[>5u\x1b[?u\x1b[<u\x1b[?u\x1bc\x1b[?u"));
  expect(replies).toEqual(["\x1b[?5u", "\x1b[?3u", "\x1b[?0u"]);
});
