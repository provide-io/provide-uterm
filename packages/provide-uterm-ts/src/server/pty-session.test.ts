//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A program of this machine's as a session, asked for its screen as a viewer asks. */

import { expect, it, onTestFinished, vi } from "vitest";
import { ask, serve } from "../testing/served.ts";

it("shows its screen, and goes on", async () => {
  const program = { command: "/bin/sh", args: ["-c", "echo ready; cat"] };
  const server = serve([{ session_id: "one", connector_type: "pty", connector_config: program }]);
  onTestFinished(() => server.runtimes.stopAll());
  await server.runtimes.start("one");
  const snapshot = async () => (await ask(server, "GET", "/api/sessions/one/snapshot?wait_ms=50")).body;
  await vi.waitFor(async () => expect((await snapshot()).screen).toContain("ready"), 5000);
  expect(await snapshot()).toMatchObject({ prompt_detected: null, cursor: { x: 0, y: 0 } });
  expect((await ask(server, "GET", "/api/sessions/one")).body.lifecycle_state).toBe("running");
});
