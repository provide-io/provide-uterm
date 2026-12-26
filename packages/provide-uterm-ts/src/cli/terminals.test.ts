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
import { findProgram, LocalTerminal, programOf, runs, type SharedTerminal, spawnTerminal } from "./terminals.ts";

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
    expect(programOf(["sh", "-c", "x"], ENV)).toEqual(["/bin/sh", "-c", "x"]);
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

  it("takes all that is left once a program that it holds up is gone", async () => {
    const asked: number[] = [];
    const terminal = await spawnTerminal(
      ["/bin/sh", "-c", "echo $$; head -c 1100000 /dev/zero; printf the-end"],
      ENV,
      (pid) => {
        asked.push(pid);
        return asked.length < 3;
      },
    );
    // Nobody reads until it has ended.
    await vi.waitFor(() => expect(asked).toHaveLength(3), 5000);
    const all = await shown(terminal);
    expect(all.endsWith("the-end")).toBe(true);
    expect(all.startsWith(`${asked[0]}\r\n`)).toBe(true);
    expect(runs(process.pid)).toBe(true);
    expect(runs(asked[0] as number)).toBe(false);
  });

  it("ends a program that does not want to", async () => {
    const terminal = await shell('trap "" HUP; echo up; while :; do sleep 1; done');
    expect(Buffer.from(await terminal.read(100)).toString()).toBe("up\r\n");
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
    const terminal = new LocalTerminal(input as unknown as ReadStream, output as unknown as WriteStream);
    terminal.start();
    return { terminal, input, output, modes };
  }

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
    const { terminal, input } = local();
    input.write(typed);
    expect(await shown(terminal)).toBe(given);
  });

  it("ends with its input, and says so when it shows nothing any more", async () => {
    const { terminal, input, output } = local();
    input.end("z");
    expect(await shown(terminal)).toBe("z");
    output.destroy();
    await expect(terminal.writeLocal(Buffer.from("x"))).rejects.toMatchObject({ code: "ERR_STREAM_DESTROYED" });
  });

  it("has whoever types wait for one that reads slowly", async () => {
    const { terminal, input } = local();
    input.write(Buffer.alloc(1 << 20));
    await vi.waitFor(() => expect(input.isPaused()).toBe(true));
    await terminal.read(4096);
    expect(input.isPaused()).toBe(false);
  });
});
