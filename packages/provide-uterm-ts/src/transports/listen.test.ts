//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { lookup } from "node:dns/promises";
import { createServer } from "node:net";
import { expect, it, onTestFinished, vi } from "vitest";
import { listenOn } from "./listen.ts";

vi.mock("node:dns/promises", { spy: true });

async function listening(host: string, port = 0) {
  const server = createServer();
  onTestFinished(() => void server.close());
  return listenOn(server, port, host);
}

it.each([
  ["127.0.0.1", "127.0.0.1"],
  ["::1", "::1"],
  ["", "::"],
])("listens on the address %j", async (host, address) => {
  expect(await listening(host)).toMatchObject({ address, port: expect.any(Number) });
  expect(lookup).not.toHaveBeenCalled();
});

it("listens where every client finds it that is given a name", async () => {
  expect((await listening("localhost")).address).toBe("127.0.0.1");
});

it("says why it cannot", async () => {
  const { port } = await listening("localhost");
  await expect(listening("127.0.0.1", port)).rejects.toThrow("EADDRINUSE");
  vi.mocked(lookup).mockRejectedValueOnce(new Error("no such name"));
  await expect(listening("nowhere")).rejects.toThrow("no such name");
});
