//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a late viewer of the shell sees, by the corpus of the reference. */

import { createHash } from "node:crypto";
import { describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { CLEAR_SCREEN, KEPT_CHARS, KEPT_LINES, KeptScreen, UshellConnector } from "./index.ts";

interface KeptRow {
  name: string;
  steps?: [output: string, kept: string][];
  made?: [text: string, times: number][];
  length?: number;
  sha256?: string;
}

const CORPUS = loadGolden<{
  lines: number;
  chars: number;
  clear: string;
  before: { screen: string; cursor: { x: number; y: number } };
  kept: KeptRow[];
  sessions: { name: string; steps: { type?: string; clear?: true; screen: string }[] }[];
}>("ushellscreen_golden.json");

describe("what is kept of a shell's output", () => {
  it("has the limits of the reference", () => {
    expect([KEPT_LINES, KEPT_CHARS, CLEAR_SCREEN]).toEqual([CORPUS.lines, CORPUS.chars, CORPUS.clear]);
  });

  it("skips a backward scan when the screen already fits and stops at the first character otherwise", () => {
    const pairs = KEPT_CHARS / 2 + 1;
    const read = vi.spyOn(String.prototype, "codePointAt");
    try {
      new KeptScreen().add("a".repeat(KEPT_CHARS));
      expect(read.mock.calls.length).toBe(0);

      // The UTF-16 length exceeds the budget, but every pair represents one character.
      new KeptScreen().add("😀".repeat(pairs));
      expect(read.mock.calls.length).toBeLessThanOrEqual(pairs);
    } finally {
      read.mockRestore();
    }
  });

  it.each(CORPUS.kept.filter(({ steps }) => steps !== undefined))("is as in the reference: $name", ({ steps }) => {
    const kept = new KeptScreen();
    for (const [output, expected] of steps ?? []) {
      kept.add(output);
      expect(kept.text).toBe(expected);
    }
  });

  it.each(CORPUS.kept.filter(({ made }) => made !== undefined))("has an end: $name", ({ made, length, sha256 }) => {
    const kept = new KeptScreen();
    for (const [text, times] of made ?? []) {
      kept.add(text.repeat(times));
    }
    expect([...kept.text]).toHaveLength(length ?? 0);
    expect(createHash("sha256").update(kept.text).digest("hex")).toBe(sha256);
  });
});

describe("a session at the shell", () => {
  it("shows nothing before the welcome was polled", async () => {
    const shell = new UshellConnector("s1");
    await shell.start();
    expect(await shell.getSnapshot()).toMatchObject(CORPUS.before);
  });

  it.each(CORPUS.sessions)("shows whoever comes late what the others see: $name", async ({ steps }) => {
    vi.useFakeTimers();
    const shell = new UshellConnector("s1");
    await shell.start();
    await shell.pollMessages();
    for (const { type, screen } of steps) {
      await (type === undefined ? shell.clear() : shell.handleInput(type));
      await vi.advanceTimersByTimeAsync(0);
      await shell.pollMessages();
      expect((await shell.getSnapshot()).screen).toBe(screen);
    }
    vi.useRealTimers();
  });

  it("has nothing on it that waits to be polled", async () => {
    vi.useFakeTimers();
    const shell = new UshellConnector("s1");
    await shell.start();
    await shell.pollMessages();
    await shell.handleInput("clear\r");
    await vi.advanceTimersByTimeAsync(0);
    expect(String((await shell.getSnapshot()).screen).endsWith("clear\r\n")).toBe(true);
    await shell.pollMessages();
    expect(String((await shell.getSnapshot()).screen).startsWith(CLEAR_SCREEN)).toBe(true);
    vi.useRealTimers();
  });
});
