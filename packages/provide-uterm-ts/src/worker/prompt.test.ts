//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { TerminalEmulator } from "../emulator/index.ts";
import { attachWorker, startWorker } from "./index.ts";
import { encodeLocalInput, encodeLocalKey, endFrame, LocalInput, LocalOutput, promptFrame } from "./wire.ts";

it("decodes quoted output and one response over every byte boundary", () => {
  const id = 0x001ddead;
  const bytes = Buffer.concat([encodeLocalInput(Buffer.from([65, 29, 66])), promptFrame(id, 80, "Choose?")]);
  for (let split = 0; split <= bytes.length; split++) {
    const output: Buffer[] = [];
    const keys: Buffer[] = [];
    const decoder = new LocalOutput(
      (data) => output.push(data),
      (raw) => keys.push(raw),
    );
    decoder.feed(bytes.subarray(0, split));
    decoder.feed(bytes.subarray(split));
    expect(Buffer.concat(output).toString()).toContain("A\x1dB");
    expect(Buffer.concat(output).toString()).toContain("Choose?");
    for (const byte of Buffer.from("😺z")) expect(decoder.consume(Buffer.from([byte]))).toBe(true);
    expect(keys).toEqual([encodeLocalKey(id, "😺")]);
    const answers: string[] = [];
    const reader = new LocalInput(
      () => {},
      () => {},
      (n, raw) => answers.push(`${n}:${raw.toString()}`),
    );
    for (const byte of Buffer.concat(keys)) reader.feed(Buffer.from([byte]));
    expect(answers).toEqual([`${id}:😺`]);
    for (const byte of endFrame(id)) decoder.feed(Buffer.from([byte]));
    expect(decoder.consume(Buffer.from("plain"))).toBe(false);
  }
});

it("rejects invalid frame lengths and prompt escapes, cancels paste without forwarding data", () => {
  const replies: Buffer[] = [];
  const decoder = () =>
    new LocalOutput(
      () => {},
      (data) => replies.push(data),
    );
  expect(() => decoder().feed(Buffer.from([29, 0]))).toThrow();
  expect(() => decoder().feed(endFrame(42))).toThrow();
  expect(() => decoder().feed(promptFrame(1, 80, "bad\x1b"))).toThrow();
  expect(() => decoder().feed(promptFrame(1, 80, "x".repeat(2049)))).toThrow();
  expect(() => encodeLocalKey(1, "ab")).toThrow();
  const reader = new LocalInput(
    () => {},
    () => {},
    () => {},
  );
  expect(() => reader.feed(Buffer.from([29, 75, 0, 0, 0, 1, 5]))).toThrow();
  const view = decoder();
  view.feed(promptFrame(7, 80, "Good?"));
  view.consume(Buffer.from("\x1b[200~not-a-key"));
  view.consume(Buffer.from("\x1b[201~tail"));
  expect(replies).toEqual([encodeLocalKey(7, null)]);
  view.close();
});

it("restores screen colors, cursor, alternate screen and mouse modes without replaying terminal commands", () => {
  const vt = new TerminalEmulator({ interactive: true, cols: 19, rows: 5, receiveEncoding: "utf-8" });
  const feed = (s: string) => vt.process(Buffer.from(s));
  feed("shell\x1b[?1049h\x1b[?10");
  feed("00;1006h\x1b[?25l\x1b[31mapp\x1b[2;4H\x1b]0;private\x07");
  const paint = vt.ansiRepaint();
  for (const match of ["\x1b[?1049h", "\x1b[?1000h", "\x1b[?1006h", "\x1b[?25l", "\x1b[2;4H", "app"])
    expect(paint).toContain(match);
  expect(paint).toMatch(/\x1b\[[0-9;]*31m/);
  expect(paint).not.toContain("private");
  expect(paint).not.toContain("shell");
  feed("\x1b[?1000;1006l\x1b[?1049l");
  expect(vt.ansiRepaint()).toContain("shell");
  expect(vt.ansiRepaint()).not.toContain("app");
  expect(vt.ansiRepaint()).not.toContain("?1006h");
  feed("\x1b[?2004h\x1bc");
  expect(vt.ansiRepaint()).not.toContain("2004h");
});

it.skipIf(process.platform === "win32")(
  "isolates host prompts, rejects stale ids, reports detach and child status",
  async ({ onTestFinished }) => {
    const dir = mkdtempSync(join(tmpdir(), "prompt-"));
    onTestFinished(() => rmSync(dir, { recursive: true, force: true }));
    const socketPath = join(dir, "s");
    const worker = await startWorker({
      id: "outside",
      socketPath,
      argv: ["/bin/sh", "-c", "printf ready; read answer; exit 17"],
    });
    try {
      expect(await worker.prompt("alone?")).toBeNull();
      await expect(worker.prompt("invalid", 0)).rejects.toThrow();
      expect(worker.exitCode).toBeNull();
      const states: boolean[] = [];
      worker.onAttachmentChange(() => {
        throw new Error("observer");
      });
      const off = worker.onAttachmentChange((connected) => states.push(connected));
      const session = await attachWorker(socketPath);
      let visible = "";
      const viewer = new LocalOutput(
        (bytes) => {
          visible += bytes.toString();
        },
        (bytes) => session.write(bytes),
      );
      session.on("data", (bytes) => viewer.feed(Buffer.from(bytes)));
      await expect.poll(() => visible).toContain("ready");
      const reply = worker.prompt("Choose?");
      await expect.poll(() => visible).toContain("Choose?");
      expect(await worker.prompt("second?")).toBeNull();
      session.write(encodeLocalKey(10, "x"));
      worker.send("held");
      await expect.poll(() => worker.snapshot().screen).toContain("held");
      expect(visible).not.toContain("held");
      expect(viewer.consume(Buffer.from("yTRAIL"))).toBe(true);
      expect(await reply).toBe("y");
      await expect.poll(() => visible).toContain("held");
      expect(worker.snapshot().screen).not.toContain("TRAIL");
      expect(await worker.prompt("timeout?", 20)).toBeNull();
      const rejected = worker.prompt("reject?");
      session.write(Buffer.from([29, 75, 0, 0, 0, 3, 2, 65, 66]));
      expect(await rejected).toBeNull();
      const question = worker.prompt("disconnect?");
      session.destroy();
      expect(await question).toBeNull();
      expect(states).toEqual([true, false]);
      off();
      worker.send("\r");
      await worker.done;
      expect(worker.exitCode).toBe(17);
    } finally {
      await worker.shutdown();
    }
  },
);

it("holds the normal screen until all overlapping alternate modes are cleared", () => {
  const vt = new TerminalEmulator({ interactive: true, cols: 19, rows: 5, receiveEncoding: "utf-8" });
  vt.process(Buffer.from("main\x1b[?47happ\x1b[?1049h\x1b[?47l"));
  expect(vt.ansiRepaint()).toContain("app");
  vt.process(Buffer.from("\x1b[?1049l"));
  expect(vt.ansiRepaint()).toContain("main");
  const plain = new TerminalEmulator({ cols: 5, rows: 2 });
  plain.process(Buffer.from("raw"));
  expect(plain.ansiRepaint()).toEqual(`\x1b[2J\x1b[H${plain.ansiScreen().replaceAll("\n", "\r\n")}`);
});

it("completes split UTF-8 only on EOF and never appends a duplicate character on a second flush", () => {
  const utf8 = new TerminalEmulator({ interactive: true, receiveEncoding: "utf-8" });
  utf8.process(Buffer.from([0xe2, 0x82]));
  expect(utf8.finish()).toBe("\ufffd");
  expect(utf8.finish()).toBe("");
  expect(utf8.getSnapshot().screen.trim()).toBe("\ufffd");
  expect(new TerminalEmulator().finish()).toBe("");
});
