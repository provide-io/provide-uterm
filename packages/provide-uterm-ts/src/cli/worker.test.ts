//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, existsSync, lstatSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { expect, it } from "vitest";
import { noTerminal, startCommand } from "../testing/command.ts";
import { validateWorker } from "../worker/index.ts";
import type { Console } from "./command.ts";
import { runUterm } from "./main.ts";
import { readBearer } from "./worker.ts";

const args = ["worker", "--id", "demo", "--socket", "/example/worker"];
it.each([
  ["attach"],
  ["attach", "--socket", "relative"],
  [...args, "--"],
  [...args, "/bin/echo"],
  [...args, "--token-file", "file", "--", "program"],
  [...args, "--token", "secret-value", "--", "program"],
  [...args, "--id", "twice", "--", "program"],
])("checks %s usage before starting a worker", async (...argv: string[]) => {
  const errors: string[] = [];
  const code = await runUterm(argv, {
    env: {},
    terminal: noTerminal,
    print: () => {},
    say: (value) => errors.push(value),
    until: async () => undefined,
  });
  expect(code).toBe(2);
  expect(errors.at(-1)).toContain(`usage: uterm-ts ${argv[0]}`);
  expect(errors.join()).not.toContain("secret-value");
});

it.skipIf(process.platform === "win32")(
  "reattaches after Ctrl+] and stdin EOF, restoring the previous terminal mode",
  async ({ onTestFinished }) => {
    const root = mkdtempSync(join(tmpdir(), "cli-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const path = join(root, "s");
    const worker = startCommand(["worker", "--id", "demo", "--socket", path, "--", "/bin/cat"]);
    await worker.up;
    // Creation precedes the chmod that makes it ready for use.
    await expect.poll(() => existsSync(path) && lstatSync(path).mode & 0o777).toBe(0o600);
    for (const method of ["escape", "eof", "stop"]) {
      const raw: boolean[] = [];
      const input = Object.assign(new PassThrough(), {
        isTTY: true,
        isRaw: false,
        setRawMode: (state: boolean) => raw.push(state),
      });
      const output = new PassThrough();
      let screen = "";
      output.on("data", (data) => {
        screen += String(data);
      });
      const client = startCommand(["attach", "--socket", path], {}, { input, output } as unknown as Console);
      await client.up;
      await expect.poll(() => client.said[0] ?? screen, { message: method }).toContain("\x1b[2J");
      if (method !== "escape") {
        expect(screen).toContain("retained");
        expect(screen).not.toContain("discarded");
      }
      if (method === "escape") {
        input.write("retained\r");
        await expect.poll(() => screen).toContain("retained");
        input.write("\x1ddiscarded");
      } else if (method === "eof") input.end();
      else await client.stop();
      expect(await client.code).toBe(0);
      expect(client.said).toEqual([]);
      expect(raw).toEqual([true, false]);
      expect(input.listenerCount("data")).toBe(0);
    }
    expect(await worker.stop()).toBe(0);
    expect(existsSync(path)).toBe(false);
  },
);

it.skipIf(process.platform === "win32")(
  "only consumes a regular bounded token file with a single printable bearer",
  async ({ onTestFinished }) => {
    const root = mkdtempSync(join(tmpdir(), "token-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const token = join(root, "token");
    const check = () =>
      validateWorker({
        argv: ["/bin/cat"],
        id: "demo",
        socketPath: join(root, "s"),
        server: "http://localhost",
        token: readBearer(token),
      });
    for (const contents of [" leading", "inner space", "tail ", "abc\n\n", "a".repeat(8193), "a".repeat(8195), ""]) {
      writeFileSync(token, contents);
      expect(check).toThrow();
    }
    writeFileSync(token, `${"a".repeat(8192)}\r\n`);
    expect(check).not.toThrow();
    rmSync(token);
    writeFileSync(join(root, "valid"), "value");
    symlinkSync("valid", token);
    expect(check).toThrow();
  },
);

it.skipIf(process.platform === "win32").each([
  ["", 1, "worker is busy or unavailable"],
  ["ready", 0, "worker disconnected (program ended or viewer fell behind)"],
] as const)("distinguishes worker EOF after %j from local detach", async (data, code, message) => {
  const root = mkdtempSync(join(tmpdir(), "at-"));
  const path = join(root, "s");
  const server = createServer((socket) => socket.end(data));
  try {
    await new Promise<void>((resolve, reject) => server.once("error", reject).listen(path, () => resolve()));
    chmodSync(path, 0o600);
    const input = new PassThrough();
    const output = new PassThrough();
    if (!data) input.end("pending");
    const client = startCommand(["attach", "--socket", path], {}, { input, output } as unknown as Console);
    expect(await client.code).toBe(code);
    expect(client.said).toEqual([expect.stringContaining(message)]);
    expect(output.read()?.toString() ?? "").toBe(data);
    if (!data) expect(input.read()?.toString()).toBe("pending");
  } finally {
    server.close();
    rmSync(root, { recursive: true, force: true });
  }
});
