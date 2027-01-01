//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter, once } from "node:events";
import { chmodSync, existsSync, linkSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { recover } from "./ownership.ts";

vi.mock("node:net", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:net")>();
  return {
    ...real,
    createConnection: () =>
      Object.assign(new EventEmitter(), {
        destroy(this: EventEmitter, error?: Error) {
          if (error) this.emit("error", error);
        },
      }),
  };
});

it.skipIf(process.platform === "win32")("keeps an unresponsive owner and refuses an out-of-range PID", async () => {
  const root = mkdtempSync(join(tmpdir(), "ow-"));
  const path = join(root, "s");
  const server = createServer().listen(path);
  await once(server, "listening");
  try {
    chmodSync(path, 0o600);
    for (const pid of ["9999999999", "2147483647"]) {
      linkSync(path, `${path}.uterm-v1-${pid}-${"b".repeat(32)}`);
      await recover(path);
      expect(existsSync(path)).toBe(true);
    }
  } finally {
    server.close();
    rmSync(root, { recursive: true, force: true });
  }
});
