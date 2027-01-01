//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter, once } from "node:events";
import { chmodSync, existsSync, linkSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { readBearer } from "../cli/worker.ts";
import { listenLocal, validateSocketPath } from "./local.ts";
import { recover } from "./ownership.ts";
import { encodeLocalKey } from "./wire.ts";

let accept: (socket: EventEmitter) => void;
let replacement: string | undefined;
let failLink = false;
let truncate = false;
vi.mock("node:net", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:net")>();
  return {
    ...real,
    createServer(options: import("node:net").ServerOpts, callback: typeof accept): Server {
      accept = callback;
      return real.createServer(options, callback);
    },
  };
});
vi.mock("node:fs", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:fs")>();
  return {
    ...real,
    renameSync: (...args: Parameters<typeof real.renameSync>) => {
      real.renameSync(...args);
      // Replace the elected claim atomically inside the private fixture directory.
      if (replacement) real.renameSync(replacement, args[1]);
    },
    readSync: (...args: Parameters<typeof real.readSync>) => (truncate ? 0 : real.readSync(...args)),
    linkSync: (...args: Parameters<typeof real.linkSync>) => {
      if (failLink) throw new Error("read only");
      return real.linkSync(...args);
    },
  };
});
afterEach(() => {
  replacement = undefined;
  failLink = false;
  truncate = false;
  vi.restoreAllMocks();
});

function setup(finished: (f: () => void) => void) {
  const root = mkdtempSync(join(tmpdir(), "lf-"));
  finished(() => rmSync(root, { recursive: true, force: true }));
  return join(root, "s");
}
it("requires Unix", () => {
  vi.stubGlobal("process", { ...process, getuid: undefined });
  try {
    expect(() => validateSocketPath("/absolute")).toThrow("Unix");
  } finally {
    vi.unstubAllGlobals();
  }
});
it.skipIf(process.platform === "win32")(
  "fails safely if the local filesystem changes during startup",
  async ({ onTestFinished }) => {
    const path = setup(onTestFinished);
    failLink = true;
    await expect(listenLocal(path, () => "")).rejects.toThrow("read only");
    expect(() => writeFileSync(path, "local", { flag: "wx" })).not.toThrow();
    truncate = true;
    expect(() => readBearer(path)).toThrow("incomplete");
  },
);
it.skipIf(process.platform === "win32")(
  "drops slow clients and does not mistake a late close for the new connection",
  async ({ onTestFinished }) => {
    const path = setup(onTestFinished);
    const local = await listenLocal(path, () => "ready");
    function viewer() {
      const socket = Object.assign(new EventEmitter(), {
        write: vi.fn(),
        destroyed: false,
        writable: true,
        writableLength: 0,
        end: vi.fn(),
        resume: vi.fn(),
        destroy: vi.fn(),
      });
      socket.destroy.mockImplementation(() => {
        socket.destroyed = true;
        socket.writable = false;
      });
      accept(socket);
      return socket;
    }
    try {
      const first = viewer();
      expect(first.resume).not.toHaveBeenCalled();
      const input = vi.fn();
      local.start(input, vi.fn());
      expect(first.resume).toHaveBeenCalledOnce();
      first.writableLength = 1 << 20;
      local.write(Buffer.from("overflow"));
      expect(first.destroy).toHaveBeenCalledOnce();
      const second = viewer();
      first.emit("data", Buffer.from("stale"));
      first.emit("close");
      expect(local.attached).toBe(true);
      const prompt = local.prompt("Continue?", 80, 1000);
      second.emit("data", Buffer.from("no forwarding"));
      second.emit("data", Buffer.concat([encodeLocalKey(1, "Y"), Buffer.from("discard")]));
      expect(await prompt).toBe("Y");
      expect(input).not.toHaveBeenCalled();
      second.emit("data", Buffer.from("after"));
      expect(input).toHaveBeenCalledExactlyOnceWith(Buffer.from("after"));
      const interrupted = local.prompt("Online?", 80, 10);
      second.emit("error", new Error("client gone"));
      const sent = second.write.mock.calls.length;
      expect(await interrupted).toBeNull();
      expect(second.write).toHaveBeenCalledTimes(sent);
      expect(local.attached).toBe(false);
    } finally {
      await local.close();
    }
  },
);

it.skipIf(process.platform === "win32")(
  "leaves ownership intact when the claim is replaced",
  async ({ onTestFinished }) => {
    const path = setup(onTestFinished);
    const source = `${path}.u`;
    const server = createServer({}, () => {}).listen(source);
    await once(server, "listening");
    chmodSync(source, 0o600);
    linkSync(source, path);
    linkSync(path, `${path}.uterm-v1-2147483647-${"a".repeat(32)}`);
    server.close();
    await once(server, "close");
    replacement = `${path}.replacement`;
    writeFileSync(replacement, "another file", { flag: "wx" });
    await recover(path);
    expect(existsSync(path)).toBe(true);
  },
);
