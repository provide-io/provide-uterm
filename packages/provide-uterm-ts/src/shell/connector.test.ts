//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import type { AnimatedResult } from "./dispatcher.ts";
import { BANNER, CLEAR_SCREEN, MAX_PENDING, PROMPT, type Send, UshellConnector, type UshellOptions } from "./index.ts";

const NOW = 1_700_000_000;
const HELLO = { ts: NOW, protocol: { min: 1, max: 1, preferred: 1 }, type: "worker_hello" };
const term = (data: string) => ({ type: "term", data, ts: NOW });

interface Step {
  type?: string;
  wrote?: string;
  watch?: number;
  saw?: string[];
  hold?: true;
  release?: true;
  rest?: true;
}
const ANIMATIONS = loadGolden<{
  fps: number;
  pages: Record<string, string>;
  rows: { name: string; steps: Step[] }[];
}>("ushellanimation_golden.json");

async function started(options: UshellOptions = {}): Promise<UshellConnector> {
  const shell = new UshellConnector("s1", { now: () => NOW, ...options });
  await shell.start();
  await shell.pollMessages();
  return shell;
}

/** All that is polled in `ms`. */
async function polled(shell: UshellConnector, ms = 0): Promise<unknown[]> {
  await vi.advanceTimersByTimeAsync(ms);
  return (await shell.pollMessages()).map(({ data }) => data);
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

describe("a session of the shell", () => {
  it("says hello once it runs, and nothing before or after", async () => {
    const shell = new UshellConnector("s1", { now: () => NOW });
    expect(shell.isConnected()).toBe(false);
    expect(await shell.pollMessages()).toEqual([]);
    await shell.start();
    expect(shell.isConnected()).toBe(true);
    expect(await shell.pollMessages()).toEqual([{ ...HELLO, input_mode: "open" }, term(BANNER + PROMPT)]);
    expect(await shell.pollMessages()).toEqual([]);
    await shell.stop();
    expect(shell.isConnected()).toBe(false);
  });

  it("echoes at once, and answers when it is polled", async () => {
    const shell = await started();
    expect(await shell.handleInput("cle")).toEqual([term("cle")]);
    expect(await shell.handleInput("\x1b[A")).toEqual([]);
    expect(await shell.handleInput("ar\r")).toEqual([term("ar\r\n")]);
    expect(await polled(shell)).toEqual([CLEAR_SCREEN + PROMPT]);
  });

  it("keeps nobody waiting for the web, and runs one line after the other", async () => {
    const answers: (() => void)[] = [];
    const send: Send = ({ url }) =>
      new Promise((resolve) => {
        answers.push(() => resolve({ status: 200, body: new TextEncoder().encode(url), more: false }));
      });
    const shell = await started({ send });
    await shell.handleInput("fetch http://a.example/\rfetch http://b.example/\rclear\r");
    expect(await shell.handleInput("x")).toEqual([term("x")]);
    expect(await polled(shell, 5000)).toEqual([]);
    expect(answers).toHaveLength(1);
    answers[0]?.();
    expect(await polled(shell)).toEqual([expect.stringContaining("http://a.example/")]);
    expect(answers).toHaveLength(2);
    answers[1]?.();
    expect(await polled(shell)).toEqual([expect.stringContaining("http://b.example/"), CLEAR_SCREEN + PROMPT]);
  });

  it("ends the request that runs when it ends, and runs no other line", async () => {
    const asked: AbortSignal[] = [];
    const send: Send = ({ signal }) => {
      asked.push(signal);
      return new Promise((_resolve, reject) => {
        signal.addEventListener("abort", () => reject(signal.reason));
      });
    };
    const shell = await started({ send });
    await shell.handleInput("fetch http://a.example/\rfetch http://b.example/\r");
    await vi.advanceTimersByTimeAsync(0);
    expect(asked.map((signal) => signal.aborted)).toEqual([false]);
    await shell.stop();
    await vi.advanceTimersByTimeAsync(0);
    expect(asked.map((signal) => signal.reason)).toEqual([new Error("the session ended")]);
    expect(await shell.pollMessages()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("asks the platform where nobody hands it a way", async () => {
    const asked = vi.fn(async (_url: string) => new Response("there"));
    vi.stubGlobal("fetch", asked);
    const shell = await started();
    await shell.handleInput("fetch http://a.example/\r");
    expect(await polled(shell)).toEqual([expect.stringContaining("there")]);
    expect(asked.mock.calls[0]?.[0]).toBe("http://a.example/");
    vi.unstubAllGlobals();
  });

  it("has the commands of its host, and lists what it works with", async () => {
    const shell = await started({ commands: { kv: (argument) => [`<${argument}>`] }, context: { env: "Env" } });
    await shell.handleInput("kv list\renv\rhelp\rhelp kv\r");
    const said = await polled(shell);
    expect(said[0]).toBe("<list>");
    expect(said[1]).toContain("Env");
    expect(said[2]).toContain("ushell commands");
    expect(said[3]).toContain("kv list  ");
  });
});

/** A shell with two commands that play something. */
const playing = (loop = false, fps = 10, frames = ["one", "two"]) =>
  started({ commands: { play: () => ({ frames, fps, loop }), other: () => ({ frames: ["other"], fps: 10, loop }) } });

describe("an animation", () => {
  it("comes a frame at a time, and the prompt after it", async () => {
    const shell = await playing();
    await shell.handleInput("play\r");
    expect(await polled(shell, 99)).toEqual([]);
    expect(await polled(shell, 1)).toEqual(["one"]);
    expect(await polled(shell, 100)).toEqual(["two", PROMPT]);
    expect(await polled(shell, 1000)).toEqual([]);
  });

  it("keeps playing during an ordinary command until interrupted", async () => {
    const shell = await playing(true);
    await shell.handleInput("play\r");
    expect(await polled(shell, 100)).toEqual(["one"]);
    await shell.handleInput("clear\r");
    expect(await polled(shell, 100)).toEqual([CLEAR_SCREEN + PROMPT, "two"]);
    await shell.handleInput("\x03");
    expect(await polled(shell, 200)).toEqual([PROMPT]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("starts again when it is told to, until the session ends", async () => {
    const shell = await playing(true);
    await shell.handleInput("play\r");
    expect(await polled(shell, 500)).toEqual(["one", "two", "one", "two", "one"]);
    await shell.stop();
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(ANIMATIONS.rows)("is seen as the reference shows it: $name", async ({ steps }) => {
    const send: Send = async ({ url }) => ({
      status: 200,
      body: new TextEncoder().encode(ANIMATIONS.pages[url]),
      more: false,
    });
    const shell = await started({ send });
    const FRAME_MS = 1000 / ANIMATIONS.fps;
    let shown = "";
    for (const { type, watch, hold, release, rest } of steps) {
      if (type !== undefined) {
        shown += (await shell.handleInput(type)).map(({ data }) => data).join("");
      }
      if (hold || release) {
        await shell.handleControl(hold ? "flow_pause" : "flow_resume");
      }
      const frames = watch ?? (hold ? 2 : rest ? 12 : 0);
      shown += (await polled(shell, frames * FRAME_MS)).join("");
    }
    // Here a command's answer is polled, so while output is held back it comes after that.
    expect(shown).toBe(steps.map(({ wrote = "", saw = [] }) => wrote + saw.join("")).join(""));
    await shell.stop();
  });

  it("may have nothing to show", async () => {
    const shell = await playing(false, 10, []);
    await shell.handleInput("play\r");
    expect(await polled(shell)).toEqual([PROMPT]);
    await shell.stop();
    expect(await shell.pollMessages()).toEqual([]);
  });

  it("gives way to the next one", async () => {
    const shell = await playing(true);
    await shell.handleInput("play\r");
    expect(await polled(shell, 100)).toEqual(["one"]);
    await shell.handleInput("other\r");
    expect(await polled(shell, 200)).toEqual(["other", "other"]);
  });

  it("waits for whoever does not poll, and loses nothing", async () => {
    const frames = Array.from({ length: MAX_PENDING + 5 }, (_value, i) => `${i}`);
    const shell = await playing(false, 1000, frames);
    await shell.handleInput("play\r");
    expect(await polled(shell, 400)).toEqual(frames.slice(0, MAX_PENDING));
    expect(await polled(shell, 400)).toEqual([...frames.slice(MAX_PENDING), PROMPT]);
  });

  it("ends where it is while it waits for whoever does not poll", async () => {
    const frames = Array.from({ length: MAX_PENDING + 5 }, (_value, i) => `${i}`);
    const shell = await playing(true, 1000, frames);
    await shell.handleInput("play\r");
    await vi.advanceTimersByTimeAsync(400);
    await shell.stop();
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("stands still while nobody can follow, and goes on from there", async () => {
    const shell = await playing(false, 10, ["one", "two", "three"]);
    await shell.handleInput("play\r");
    expect(await polled(shell, 100)).toEqual(["one"]);
    await shell.handleControl("flow_pause");
    await vi.advanceTimersByTimeAsync(1000);
    await shell.handleControl("flow_resume");
    expect(await polled(shell, 0)).toEqual([]);
    expect(await polled(shell, 300)).toEqual(["two", "three", PROMPT]);
  });

  it("does not begin once the session ended", async () => {
    let answer: (result: AnimatedResult) => void = () => undefined;
    const answered = new Promise<AnimatedResult>((resolve) => {
      answer = resolve;
    });
    const shell = await started({ commands: { play: () => answered } });
    await shell.handleInput("play\r");
    await vi.advanceTimersByTimeAsync(0);
    await shell.stop();
    answer({ frames: ["one"], fps: 10, loop: true });
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("a shell that ends without notice", () => {
  it("knows what is typed of a line, unless something goes on", async () => {
    const shell = await playing(false, 10, ["one"]);
    expect(shell.typed).toBe("");
    const told: unknown[] = [];
    const telling: UshellConnector = new UshellConnector("s1", {
      ready: () => void telling.pollMessages().then(() => told.push(telling.typed)),
    });
    await telling.start();
    await telling.handleInput("clear\r");
    await vi.advanceTimersByTimeAsync(0);
    expect(told.at(-1)).toBe("");
    await shell.handleInput("pla");
    expect(shell.typed).toBe("pla");
    await shell.handleInput("y\r");
    // It runs, then it moves, then the prompt waits to be seen.
    expect(shell.typed).toBeUndefined();
    await vi.advanceTimersByTimeAsync(50);
    expect(shell.typed).toBeUndefined();
    await vi.advanceTimersByTimeAsync(300);
    expect(shell.typed).toBeUndefined();
    await shell.pollMessages();
    expect(shell.typed).toBe("");
    await shell.handleInput("play\r");
    await vi.advanceTimersByTimeAsync(50);
    await shell.handleInput("\x03");
    expect(await polled(shell)).toEqual([PROMPT]);
    expect(shell.typed).toBe("");
  });

  it("is followed by one that goes on with the line", async () => {
    const first = await started();
    await first.handleInput("help cle");
    const { screen } = first.snapshot();
    const second = new UshellConnector("");
    second.goOn(String(screen), first.typed);
    expect(second.isConnected()).toBe(true);
    expect(await second.pollMessages()).toEqual([]);
    expect(second.snapshot()).toMatchObject({ screen, cursor: { x: [...PROMPT].length + 8 } });
    expect((await second.handleInput("\x7fear\r")).map(({ data }) => data)).toEqual(["\b \bear\r\n"]);
    expect(await polled(second)).toEqual([expect.stringContaining("terminal screen")]);
  });

  it("is followed by one that begins a line where something went on", async () => {
    const shell = new UshellConnector("");
    shell.goOn("a picture", undefined);
    expect(shell.snapshot().screen).toBe("a picture");
    expect((await shell.pollMessages()).map(({ data }) => data)).toEqual([`\r\n${PROMPT}`]);
    expect(shell.snapshot().screen).toBe(`a picture\r\n${PROMPT}`);
  });
});

describe("what is asked of the session", () => {
  it("shows the screen that the others have", async () => {
    const shell = await started();
    const snapshot = await shell.getSnapshot();
    expect(snapshot).toEqual({
      type: "snapshot",
      screen: BANNER + PROMPT,
      cursor: { x: [...PROMPT].length, y: 1 },
      cols: 80,
      rows: 24,
      screen_hash: expect.stringMatching(/^[0-9a-f]{16}$/),
      cursor_at_end: true,
      has_trailing_space: false,
      prompt_detected: { prompt_id: "ushell_prompt" },
      ts: NOW,
    });
    await shell.handleInput("ab");
    const later = await shell.getSnapshot();
    expect([later.screen, later.cursor]).toEqual([`${BANNER}${PROMPT}ab`, { x: [...PROMPT].length + 2, y: 1 }]);
    expect(later.screen_hash).not.toBe(snapshot.screen_hash);
    await shell.handleInput("\x7f\x7fclear\r");
    await polled(shell);
    expect((await shell.getSnapshot()).screen).toBe(CLEAR_SCREEN + PROMPT);
  });

  it("loses nothing but the animation when that is ended", async () => {
    const play = () => ({ frames: ["one"], fps: 10, loop: true });
    const shell = await started({ commands: { play } });
    await shell.handleInput("play\r");
    await vi.advanceTimersByTimeAsync(200);
    await shell.handleInput("clear\r\x03");
    expect(await polled(shell)).toEqual([CLEAR_SCREEN + PROMPT, PROMPT]);
  });

  it("says when there is something to poll", async () => {
    const ready = vi.fn();
    const shell = new UshellConnector("s1", { now: () => NOW, ready });
    await shell.start();
    expect(ready).toHaveBeenCalled();
    ready.mockClear();
    await shell.handleInput("cle");
    expect(ready).not.toHaveBeenCalled();
    await shell.handleInput("ar\r");
    await vi.advanceTimersByTimeAsync(0);
    expect(ready).toHaveBeenCalledTimes(1);
  });

  it("holds its output back while its viewers cannot follow", async () => {
    const shell = await started();
    expect(await shell.handleControl("flow_pause")).toEqual([]);
    await shell.handleInput("clear\r");
    // Nothing else that is asked lets it go.
    await shell.handleControl("snapshot_request");
    await shell.handleControl("step");
    expect(await polled(shell)).toEqual([]);
    expect(await shell.handleControl("flow_resume")).toEqual([]);
    expect(await polled(shell)).toEqual([CLEAR_SCREEN + PROMPT]);
  });

  it("answers a request for a screen, and takes no note of a lease", async () => {
    const shell = await started();
    expect(await shell.handleControl("snapshot_request")).toEqual([await shell.getSnapshot()]);
    for (const action of ["pause", "resume", "step"]) {
      expect(await shell.handleControl(action)).toEqual([]);
    }
    await shell.handleInput("clear\r");
    expect(await polled(shell)).toEqual([CLEAR_SCREEN + PROMPT]);
  });

  it("updates the pending welcome without adding a mode to terminal output", async () => {
    const shell = new UshellConnector("s1", { now: () => NOW });
    await shell.start();
    await shell.setMode("hijack");
    expect(await shell.pollMessages()).toEqual([{ ...HELLO, input_mode: "hijack" }, term(BANNER + PROMPT)]);
  });

  it("describes itself, forgets the line, and says the mode it is told", async () => {
    const shell = await started();
    await shell.handleInput("it's");
    expect(await shell.getAnalysis()).toBe('[ushell analysis — session: s1]\nconnected: True\ncurrent_line: "it\'s"');
    expect(await shell.clear()).toEqual([term(CLEAR_SCREEN + PROMPT)]);
    expect(await shell.setMode("hijack")).toEqual([{ ...HELLO, input_mode: "hijack" }]);
    await shell.stop();
    expect(await shell.getAnalysis()).toContain("connected: False\ncurrent_line: ''");
  });

  it("reads the clock itself unless it is told", async () => {
    vi.setSystemTime(NOW * 1000);
    expect((await new UshellConnector("s1").getSnapshot()).ts).toBe(NOW);
  });
});
