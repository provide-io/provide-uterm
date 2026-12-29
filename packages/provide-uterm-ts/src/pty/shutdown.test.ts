//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { expect, it, onTestFinished } from "vitest";
import { spawnNodePty } from "./index.ts";

const spec = resolve(import.meta.dirname, "../../../../spec/pty_shutdown.json");
const { script, ready, saved, background_writer: writer } = JSON.parse(readFileSync(spec, "utf8")) as {
  script: string;
  ready: string;
  saved: string;
  background_writer: { script: string; output: string };
};

it("ends after the program exits even when another writer has the terminal open", async () => {
  const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", writer.script] });
  onTestFinished(() => backend.close());
  await expect.poll(() => backend.isAlive(), { timeout: 5000 }).toBe(false);
  expect(new TextDecoder().decode(backend.read())).toContain(writer.output);
}, 8000);

it.each([true, false])("drains output while the hangup handler saves (echo=%s)", async (echo) => {
  const folder = mkdtempSync(join(tmpdir(), "uterm-shutdown-"));
  const path = join(folder, "saved");
  onTestFinished(() => rmSync(folder, { recursive: true }));
  const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", script, path], echo });
  onTestFinished(() => backend.close());
  let output = "";
  await expect.poll(() => (output += new TextDecoder().decode(backend.read())), { timeout: 5000 }).toContain(ready);
  const closing = backend.close();
  expect(() => backend.write(new Uint8Array([97]))).toThrow();
  await Promise.all([closing, backend.close()]);
  expect(readFileSync(path, "utf8")).toBe(saved);
  expect(new TextDecoder().decode(backend.read())).toContain("closing");
  expect(() => process.kill(backend.pid, 0)).toThrow();
});

it("reaps a program that ignores the hangup", async () => {
  const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "trap '' HUP; echo ready; exec sleep 10"] });
  onTestFinished(() => backend.close());
  let output = "";
  await expect.poll(() => (output += new TextDecoder().decode(backend.read()))).toContain("ready");
  await backend.close();
  expect(backend.isAlive()).toBe(false);
  expect(() => process.kill(backend.pid, 0)).toThrow();
});

it("lets a hangup handler run for 600 milliseconds before escalating", async () => {
  const command = "trap 'sleep 0.6; echo finished; exit' HUP; echo ready; while :; do sleep 0.05; done";
  const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", command] });
  onTestFinished(() => backend.close());
  let output = "";
  await expect.poll(() => (output += new TextDecoder().decode(backend.read()))).toContain("ready");
  await backend.close();
  expect(new TextDecoder().decode(backend.read())).toContain("finished");
});
