//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";
import { spawnNodePty } from "./index.ts";

const { terminal } = vi.hoisted(() => ({ terminal: { current: {} as Record<string, unknown> } }));
vi.mock("node-pty", () => ({ spawn: () => terminal.current }));

const folder = mkdtempSync(join(tmpdir(), "uterm-pty-input-"));
const typed = join(folder, "typed");
afterAll(() => rmSync(folder, { recursive: true }));

let written: string[];
beforeEach(() => {
  written = [];
  terminal.current = {
    pid: 1,
    onData: () => {},
    onExit: () => {},
    kill: () => {},
    write: (data: Uint8Array) => written.push(new TextDecoder().decode(data)),
  };
});

async function type(text: string): Promise<void> {
  const backend = await spawnNodePty({ command: "/bin/sh" });
  backend.write(new TextEncoder().encode(text));
  await backend.close();
}

describe("where what is typed goes", () => {
  it("is node-pty, where a terminal has no descriptor", async () => {
    await type("ls\n");
    expect(written).toEqual(["ls\n"]);
  });

  it("is the terminal's descriptor", async () => {
    terminal.current = { ...terminal.current, fd: openSync(typed, "w"), _socket: { destroyed: false } };
    await type("ls\n");
    expect([written, readFileSync(typed, "utf8")]).toEqual([[], "ls\n"]);
  });

  it("is nowhere once that is closed, as its number may be somebody else's", async () => {
    terminal.current = { ...terminal.current, fd: openSync(typed, "w"), _socket: { destroyed: true } };
    await type("secret\n");
    expect([written, readFileSync(typed, "utf8")]).toEqual([[], ""]);
  });

  it("does not matter when the terminal takes nothing more", async () => {
    terminal.current = { ...terminal.current, fd: openSync(typed, "r"), _socket: { destroyed: false } };
    await type("ls\n");
    expect(written).toEqual([]);
  });
});
