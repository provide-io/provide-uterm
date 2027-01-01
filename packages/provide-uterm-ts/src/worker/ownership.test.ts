//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { once } from "node:events";
import {
  chmodSync,
  existsSync,
  linkSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { listenLocal } from "./local.ts";
import { ownerPath } from "./ownership.ts";

it("requires a refused private worker socket and absent owner, and preserves a replacement", async ({
  onTestFinished,
}) => {
  const dir = mkdtempSync(join(tmpdir(), "ow-"));
  onTestFinished(() => rmSync(dir, { recursive: true, force: true }));
  const path = join(dir, "s");
  const source = `${path}.u`;
  const server = createServer((socket) => socket.destroy()).listen(source);
  await once(server, "listening");
  onTestFinished(() => {
    if (server.listening) server.close();
  });
  chmodSync(source, 0o600);
  linkSync(source, path);
  const start = () => listenLocal(path, () => "");
  await expect(start()).rejects.toThrow(/exists/);
  const live = ownerPath(path);
  linkSync(path, live);
  await expect(start()).rejects.toThrow(/exists/);
  const marker = `${path}.uterm-v1-2147483647-${"a".repeat(32)}`;
  renameSync(live, marker);
  await expect(start()).rejects.toThrow(/exists/);
  server.close();
  await once(server, "close");
  const local = await start();
  expect(existsSync(marker)).toBe(false);
  unlinkSync(path);
  writeFileSync(path, "mine");
  await local.close();
  expect(readFileSync(path, "utf8")).toBe("mine");
});

it.skipIf(process.platform === "win32")(
  "bounds shutdown when a viewer keeps its write side open",
  async ({ onTestFinished }) => {
    const dir = mkdtempSync(join(tmpdir(), "halt-"));
    onTestFinished(() => rmSync(dir, { recursive: true, force: true }));
    const path = join(dir, "s");
    const local = await listenLocal(path, () => "ready");
    local.start(
      () => {},
      () => {},
    );
    const { createConnection } = await import("node:net");
    const viewer = createConnection({ path, allowHalfOpen: true });
    await once(viewer, "data");
    try {
      await local.close();
      expect(local.attached).toBe(false);
    } finally {
      viewer.destroy();
    }
  },
);
