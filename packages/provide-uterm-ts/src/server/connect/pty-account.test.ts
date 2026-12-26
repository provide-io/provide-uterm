//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { userInfo } from "node:os";
import { expect, it, vi } from "vitest";
import { HostedPty } from "./pty.ts";

vi.mock("node:os", async (original) => ({
  ...(await original<typeof import("node:os")>()),
  userInfo: vi.fn(() => {
    throw new Error("account database unavailable");
  }),
}));

it("can run a program as the server without an account database", async () => {
  const connector = new HostedPty("one", "one", { command: "/bin/sh", args: ["-c", "echo ok"] });
  try {
    await connector.start();
    expect(userInfo).not.toHaveBeenCalled();
  } finally {
    await connector.stop();
  }
});

it("still requires a lookup when a program names an account", async () => {
  const connector = new HostedPty("two", "two", { command: "/bin/sh", username: "ada" });
  await expect(connector.start()).rejects.toThrow("account database unavailable");
});
