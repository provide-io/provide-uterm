//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { startCommand } from "../testing/command.ts";
import { encodeLocalKey, encodeLocalResize } from "../worker/index.ts";
import { endFrame, promptFrame } from "../worker/wire.ts";
import type { Console } from "./command.ts";
import { attachConsole } from "./worker.ts";

function setup() {
  const stream = () =>
    Object.assign(new EventEmitter(), {
      pause: vi.fn(),
      resume: vi.fn(),
      write: vi.fn(() => true),
      isTTY: true,
      columns: 90,
      rows: 32,
    });
  const socket = Object.assign(stream(), {
    writableNeedDrain: false,
    end: vi.fn(),
    destroy(this: EventEmitter, error?: Error) {
      if (error) this.emit("error", error);
      this.emit("close");
    },
  });
  const input = Object.assign(stream(), {
    readableFlowing: true,
    readableEnded: false,
    isRaw: true,
    setRawMode: vi.fn(),
  });
  const output = stream();
  const attach = (initial?: Buffer) =>
    attachConsole(
      socket as unknown as Socket,
      { input, output } as unknown as Console,
      new AbortController().signal,
      initial,
    );
  return { input, output, socket, attach };
}

it("delays input until a repaint and coalesces resizes while writes are blocked", async () => {
  const { input, output, socket, attach } = setup();
  socket.write.mockReturnValueOnce(false);
  output.write.mockReturnValueOnce(false);
  const result = attach();
  expect(input.listenerCount("data")).toBe(0);
  socket.emit("data", Buffer.from("first"));
  expect(socket.write).toHaveBeenCalledWith(encodeLocalResize(90, 32));
  expect(socket.pause).toHaveBeenCalledOnce();
  output.emit("drain");
  expect(socket.resume).toHaveBeenCalledOnce();
  socket.writableNeedDrain = true;
  Object.assign(output, { columns: 0, rows: 0 });
  output.emit("resize");
  Object.assign(output, { columns: 147, rows: 75 });
  output.emit("resize");
  Object.assign(output, { columns: 999, rows: 999 });
  output.emit("resize");
  expect(socket.write).toHaveBeenCalledOnce();
  socket.writableNeedDrain = false;
  socket.emit("drain");
  expect(socket.write).toHaveBeenLastCalledWith(encodeLocalResize(512, 256));
  socket.emit("drain");
  socket.write.mockReturnValueOnce(false);
  input.emit("data", Buffer.from("key"));
  input.emit("data", Buffer.from("\x1d"));
  input.emit("data", Buffer.from("discarded"));
  socket.emit("drain");
  expect(socket.write).toHaveBeenLastCalledWith(Buffer.from("key"));
  expect(socket.end).toHaveBeenCalledOnce();
  socket.emit("close");
  expect(await result).toBe(false);
  expect(input.setRawMode).toHaveBeenLastCalledWith(true);
  expect(output.listenerCount("resize")).toBe(0);
});

it("prefers an explicit initial size and returns on prior stdin EOF", async () => {
  const { input, socket, attach } = setup();
  input.readableEnded = true;
  const initial = encodeLocalResize(60, 20);
  const result = attach(initial);
  socket.emit("data", Buffer.from("ready"));
  expect(socket.write).toHaveBeenCalledWith(initial);
  expect(socket.end).toHaveBeenCalledOnce();
  socket.emit("close");
  expect(await result).toBe(false);
});
it("restores the CLI on terminal errors, including an already blocked socket", async () => {
  const { socket, output, attach } = setup();
  socket.writableNeedDrain = true;
  const result = attach();
  socket.emit("data", Buffer.from("ready"));
  socket.emit("drain");
  output.emit("error", new Error("display gone"));
  await expect(result).rejects.toThrow("display gone");
});

it.skipIf(process.platform === "win32")(
  "checks CLI options and passes the requested grid and program environment",
  async ({ onTestFinished }) => {
    const root = mkdtempSync(join(tmpdir(), "argv-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const path = join(root, "s");
    const common = ["worker", "--id", "id", "--socket", path];
    for (const bad of [
      ["--env", "a"],
      ["--env", "a=a", "--env", "a=b"],
      ["--env", "bad-key=x"],
      ["--cwd", "relative"],
      ["--background", "#123"],
      ["--foreground", "abcdef"],
      ["--cols", "1e2"],
      ["--rows", "0"],
    ]) {
      expect(await startCommand([...common, ...bad, "--", "/bin/cat"]).code).toBe(2);
    }
    expect(await startCommand(["worker", "--socket", path, "--", "true"]).code).toBe(2);
    expect(await startCommand(["worker", "--id", "demo", "--", "true"]).code).toBe(2);
    expect(await startCommand(["attach", "--socket", path, "--rows", "20"]).code).toBe(2);
    expect(
      await startCommand(["attach", "--socket", path, "--cols", "60", "--rows", "20"], {}, {
        ...setup(),
      } as unknown as Console).code,
    ).toBe(1);
    const report = join(root, "size");
    const worker = startCommand([
      ...common,
      "--cwd",
      root,
      "--foreground",
      "#0f23AF",
      "--background",
      "#456789",
      "--env",
      "HELLO=one=two",
      "--env",
      "AGAIN=",
      "--cols",
      "91",
      "--rows",
      "34",
      "--",
      "/bin/sh",
      "-c",
      'printf "%s:%s:" "$HELLO" "$AGAIN" > size; stty size >> size',
    ]);
    expect(await worker.code).toBe(0);
    const { readFileSync } = await import("node:fs");
    expect(readFileSync(report, "utf8").trim()).toBe("one=two::34 91");
    writeFileSync(path, "existing");
    expect(await startCommand([...common, "--", "true"]).code).toBe(1);
    const token = join(root, "token");
    writeFileSync(token, "local-test\n");
    const stopped = startCommand([...common, "--server", "http://127.0.0.1", "--token-file", token, "--", "true"]);
    expect(await stopped.stop()).toBe(0);
  },
);

it("releases a paused stdin handle when the CLI detaches", async () => {
  const { input, socket, attach } = setup();
  const unref = vi.fn();
  Object.assign(input, { readableFlowing: false, unref });
  const stdin = vi.spyOn(process, "stdin", "get").mockReturnValue(input as unknown as typeof process.stdin);
  try {
    const result = attach();
    socket.emit("data", Buffer.from("ready"));
    input.emit("end");
    socket.emit("close");
    expect(await result).toBe(false);
    expect(unref).toHaveBeenCalledOnce();
  } finally {
    stdin.mockRestore();
  }
});

it("answers only on the prompt channel, pauses under pressure and closes on malformed control", async () => {
  const { socket, input, output, attach } = setup();
  const result = attach();
  socket.emit("data", Buffer.from("first"));
  for (const blocked of [false, true]) {
    const id = blocked ? 42 : 41;
    socket.emit("data", promptFrame(id, 80, "Continue?"));
    socket.emit("data", Buffer.from("suppressed"));
    socket.write.mockReturnValueOnce(!blocked);
    input.emit("data", Buffer.from("yignored"));
    expect(socket.write).toHaveBeenLastCalledWith(encodeLocalKey(id, "y"));
    if (blocked) expect(input.pause).toHaveBeenCalledOnce();
    socket.emit("data", endFrame(id));
  }
  expect(output.write).not.toHaveBeenCalledWith(Buffer.from("suppressed"));
  socket.emit("data", Buffer.from([29, 99]));
  await expect(result).rejects.toThrow("invalid worker output");
  expect(input.listenerCount("data")).toBe(0);
});

it("balances a single keyboard save across repaints and restores the caller on detach", async () => {
  const { socket, input, output, attach } = setup();
  const result = attach();
  socket.emit("data", Buffer.from("first\x1b[=1u"));
  socket.emit("data", Buffer.from("again\x1b[=1u"));
  input.emit("data", Buffer.from([0x1d]));
  socket.emit("close");
  await result;
  const printed = output.write.mock.calls.map((call) => call.toString()).join("");
  expect(printed.split("\x1b[>0u").length - 1).toBe(1);
  expect(printed.split("\x1b[<u").length - 1).toBe(1);
  expect(printed.indexOf("\x1b[>")).toBeLessThan(printed.indexOf("first"));
  expect(printed).toContain("\x1b[?25h");
  expect(printed).toContain("\x1b[?1;9;1000;1002;1003;1004;1005;1006;1015;1016;2004l");
});

it("paints even when a terminal answers no queries", async () => {
  const { socket, input, output, attach } = setup();
  const result = attach();
  socket.emit("data", Buffer.from("ready"));
  const printed = output.write.mock.calls.map((call) => call.toString()).join("");
  expect(printed).toContain("ready");
  expect(printed).not.toContain("\x1b]11;?");
  expect(printed).not.toContain("\x1b[6n");
  input.emit("data", Buffer.from([0x1d]));
  socket.emit("close");
  await result;
});
