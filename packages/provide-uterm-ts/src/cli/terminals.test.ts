//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The terminals that are shared: a program's own, and the one a command runs in. */

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import type { ReadStream, WriteStream } from "node:tty";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { runs, stall } from "../testing/processes.ts";
import { findProgram, LocalTerminal, programOf, type SharedTerminal, spawnTerminal } from "./terminals.ts";

const ENV = { PATH: "/usr/bin:/bin" };

/** Everything `terminal` shows until it ends. */
async function shown(terminal: SharedTerminal): Promise<string> {
  const chunks: Uint8Array[] = [];
  for (;;) {
    const chunk = await terminal.read(4096);
    if (chunk.length === 0) {
      return Buffer.concat(chunks).toString("latin1");
    }
    expect(chunk.length).toBeLessThanOrEqual(4096);
    chunks.push(chunk);
  }
}

/** Startup lines can span reads or share a chunk with the program's output. */
async function firstLine(terminal: SharedTerminal): Promise<string> {
  let line = "";
  while (line.length < 100) {
    const [byte] = await terminal.read(1);
    if (byte === undefined) throw new Error("terminal closed before its startup line");
    line += String.fromCharCode(byte);
    if (byte === 10) return line;
  }
  throw new Error("terminal startup line exceeded 100 bytes");
}

/** A shell that runs `script`. */
async function shell(script: string, env: Record<string, string | undefined> = ENV): Promise<SharedTerminal> {
  const terminal = await spawnTerminal(["/bin/sh", "-c", script], env);
  onTestFinished(() => terminal.close());
  return terminal;
}

describe("finding a program", () => {
  it("looks where a shell looks", () => {
    const root = mkdtempSync(join(tmpdir(), "uterm-terminals-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    mkdirSync(join(root, "tool"));
    mkdirSync(join(root, "bin"));
    writeFileSync(join(root, "bin", "tool"), "", { mode: 0o755 });
    writeFileSync(join(root, "bin", "data"), "", { mode: 0o644 });
    expect(findProgram("tool", `${root}:/nowhere:${root}/bin`)).toBe(join(root, "bin", "tool"));
    expect(findProgram("data", `${root}/bin`)).toBeUndefined();
    expect(findProgram(`${root}/bin/tool`, "")).toBe(`${root}/bin/tool`);
    expect(findProgram("tool", "")).toBeUndefined();
  });

  it("takes the user's shell when there is no command", () => {
    expect(programOf(["sh", "-c", "x"], { PATH: "/bin" })).toEqual(["/bin/sh", "-c", "x"]);
    expect(programOf([], { SHELL: "/bin/cat" })).toEqual(["/bin/cat"]);
    expect(programOf([], { SHELL: "" })).toEqual(["/bin/sh"]);
    expect(() => programOf(["nothing-like-it"], ENV)).toThrow("cannot start nothing-like-it: no such program");
    expect(() => programOf(["sh"], {})).toThrow("cannot start sh");
  });
});

describe("a terminal for a program", () => {
  it("shows its bytes as they are, with all of the user's environment", async () => {
    const terminal = await shell('printf "\\377$MINE"; test -t 0 && echo tty', { ...ENV, MINE: "own", NOT: undefined });
    expect(await shown(terminal)).toBe("\xffowntty\r\n");
    // It has ended: nothing to end.
    await terminal.close();
  });

  it("types into it, whoever asks", async () => {
    const terminal = await shell('read a; read b; echo "<$a$b>"');
    await terminal.write(Buffer.from("o\n"));
    await terminal.writeLocal(Buffer.from("k\n"));
    expect(await shown(terminal)).toContain("<ok>");
  });

  it("has a program wait that nobody reads, and loses none of its last output", async () => {
    const terminal = await shell("head -c 1500000 /dev/zero; printf the-end");
    // Long enough for it to have ended, had it not been held up.
    await new Promise((resolve) => setTimeout(resolve, 1000));
    const all = await shown(terminal);
    expect(all.length).toBe(1_500_007);
    expect(all.endsWith("the-end")).toBe(true);
  });

  it.each([
    // What is left fits into a terminal on Linux, so that the program has ended before it is read.
    ["held up", 1_060_000],
    ["read", 500],
  ])("loses nothing of a program that is %s when this process is busy at its end", async (how, size) => {
    const terminal = await shell(`echo $$; read go; head -c ${size} /dev/zero; printf the-end`);
    const pid = Number.parseInt(await firstLine(terminal), 10);
    await terminal.write(Buffer.from("go\n"));
    const reading = how === "read" ? shown(terminal) : undefined;
    const began = performance.now();
    while (runs(pid) && performance.now() - began < 1500) {
      await new Promise((resolve) => setTimeout(resolve, 1));
    }
    // Longer than a terminal is kept once its program has ended.
    await new Promise((resolve) => setTimeout(resolve, 10));
    stall(300);
    const all = await (reading ?? shown(terminal));
    expect(all.slice(all.indexOf("\0"))).toBe(`${"\0".repeat(size)}the-end`);
  });

  it.each(["exec cat /dev/zero", "cat /dev/zero", "head -c 1500000 /dev/zero"])(
    "ends a program that waits because nobody reads: %s",
    async (program) => {
      const terminal = await shell(`echo $$; ${program}`);
      const pid = Number.parseInt(await firstLine(terminal), 10);
      await new Promise((resolve) => setTimeout(resolve, 500));
      await terminal.close();
      expect(runs(pid)).toBe(false);
      // Not all that it would have shown by then.
      expect((await shown(terminal)).length).toBeLessThan(1_500_000);
    },
  );

  it("shows what a program still says when it is ended", async () => {
    const terminal = await shell('trap "echo bye; exit" HUP; echo up; while :; do sleep 0.1; done');
    expect(await firstLine(terminal)).toBe("up\r\n");
    await terminal.close();
    expect(await shown(terminal)).toBe("bye\r\n");
  });

  it("ends a program that does not want to", async () => {
    const terminal = await shell('trap "" HUP; echo up; while :; do sleep 1; done');
    expect(await firstLine(terminal)).toBe("up\r\n");
    await terminal.close();
    expect(await terminal.read(1)).toEqual(new Uint8Array());
  });
});

describe("the terminal a command runs in", () => {
  /** One, with what was made of it. */
  function local() {
    const modes: boolean[] = [];
    const input = Object.assign(new PassThrough(), { isTTY: true, setRawMode: (raw: boolean) => modes.push(raw) });
    const output = new PassThrough();
    const stopped = vi.fn();
    const terminal = new LocalTerminal(input as unknown as ReadStream, output as unknown as WriteStream, stopped);
    terminal.start();
    return { terminal, input, output, modes, stopped };
  }

  it("reads a split startup line and leaves the next bytes for the caller", async () => {
    const { terminal, input } = local();
    input.write("up");
    input.write("\r");
    input.end("\nnext");
    expect(await firstLine(terminal)).toBe("up\r\n");
    expect(await shown(terminal)).toBe("next");
    await terminal.close();
  });

  it("gives each key, and shows what comes", async () => {
    const { terminal, input, output, modes } = local();
    input.write("abc");
    expect(Buffer.from(await terminal.read(2)).toString()).toBe("ab");
    expect(Buffer.from(await terminal.read(2)).toString()).toBe("c");
    await terminal.write(Buffer.from("x"));
    await terminal.writeLocal(Buffer.from("y"));
    expect(Buffer.concat([output.read(), output.read()]).toString()).toBe("xy");
    expect(modes).toEqual([true]);
    await terminal.close();
    await terminal.close();
    expect(modes).toEqual([true, false]);
    expect(input.isPaused()).toBe(true);
    expect((await terminal.read(1)).length).toBe(0);
  });

  it.each([
    ["ab\x03cd", "ab"],
    ["\x03", ""],
  ])("ends with Ctrl-C, and not before: %j", async (typed, given) => {
    const { terminal, input, stopped } = local();
    input.write("0");
    expect((await terminal.read(1)).length).toBe(1);
    expect(stopped).not.toHaveBeenCalled();
    input.write(typed);
    expect(await shown(terminal)).toBe(given);
    expect(stopped).toHaveBeenCalledOnce();
  });

  it("ends with its input, and says so when it shows nothing any more", async () => {
    const { terminal, input, output } = local();
    input.end("z");
    expect(await shown(terminal)).toBe("z");
    output.destroy();
    await expect(terminal.writeLocal(Buffer.from("x"))).rejects.toMatchObject({ code: "ERR_STREAM_DESTROYED" });
  });

  it("resumes once when the unread bytes drop below the threshold", async () => {
    const { input, terminal } = local();
    const resume = vi.spyOn(input, "resume");
    input.emit("data", Buffer.alloc((1 << 20) + 1));
    expect(input.isPaused()).toBe(true);
    await terminal.read(1);
    expect(input.isPaused()).toBe(true);
    await terminal.read(1);
    expect(input.isPaused()).toBe(false);
    await terminal.read(1);
    expect(resume).toHaveBeenCalledOnce();
    await terminal.close();
  });

  it("keeps input paused when draining a full buffer after close", async () => {
    const { input, terminal } = local();
    const size = 1 << 20;
    input.emit("data", Buffer.alloc(size));
    await terminal.close();
    for (const event of ["data", "end", "error"]) expect(input.listenerCount(event)).toBe(0);
    expect(await terminal.read(size)).toHaveLength(size);
    expect(input.isPaused()).toBe(true);
    expect(await terminal.read(1)).toHaveLength(0);
  });

  it("ends a pending read on input failure and ignores later data", async () => {
    const { input, terminal } = local();
    const pending = terminal.read(1);
    input.emit("error", new Error("input closed"));
    input.emit("data", Buffer.from("late"));
    expect(await pending).toHaveLength(0);
    expect(await terminal.read(1)).toHaveLength(0);
    await terminal.close();
  });

  it("has whoever types wait for one that reads slowly", async () => {
    const { terminal, input } = local();
    input.write(Buffer.alloc(1 << 20));
    await vi.waitFor(() => expect(input.isPaused()).toBe(true));
    await terminal.read(4096);
    expect(input.isPaused()).toBe(false);
  });
});
