//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, expect, it, vi } from "vitest";
import { UshellConnector } from "../shell/connector.ts";
import { Deployment } from "../testing/cf-session.ts";
import { configFromEnv, Session } from "./index.ts";
import { SessionShell } from "./session-shell.ts";

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function runningShell() {
  const { ctx, env } = new Deployment("ushell-test");
  const session = new Session(ctx, env, configFromEnv(env));
  const shell = new SessionShell(session, ctx.storage);
  session.shell = shell;
  await shell.start();
  return { session, shell, save: vi.spyOn(session.state, "putAway") };
}

it("leaves the last stored screen alone when there is no terminal output", async () => {
  const { shell, save } = await runningShell();
  await shell.take({ type: "input", data: "" });
  expect(save).not.toHaveBeenCalled();
});

it("discards output from a shell replaced before its input completed", async () => {
  const { session, shell, save } = await runningShell();
  const publish = vi.spyOn(session, "publish");
  const pending = shell.take({ type: "input", data: "late" });
  session.shell = undefined;
  await pending;
  expect(publish).not.toHaveBeenCalled();
  expect(save).not.toHaveBeenCalled();
});

it("stores a moving screen once a full second has elapsed", async () => {
  vi.useFakeTimers({ toFake: ["performance"] });
  const { shell, save } = await runningShell();
  vi.spyOn(UshellConnector.prototype, "typed", "get").mockReturnValue(undefined);
  await shell.take({ type: "input", data: "a" });
  save.mockClear();
  vi.advanceTimersByTime(999);
  await shell.take({ type: "input", data: "b" });
  expect(save).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1);
  await shell.take({ type: "input", data: "c" });
  expect(save).toHaveBeenCalledOnce();
  expect(save.mock.calls[0]?.[0].screen).toMatch(/abc$/);
});
