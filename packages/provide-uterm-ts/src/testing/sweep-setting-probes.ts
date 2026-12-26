//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server with and without each setting clears away by itself, once its timers have come round. */

import { readdirSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { vi } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { must } from "./golden.ts";
import { JWT_AUTH } from "./jwt-auth.ts";
import { joinWorker, WORKER_TOKEN } from "./socket-harness.ts";

/** The longest pause between two looks, in milliseconds. */
const EVERY_SWEEP_MS = 300_000;

/** Run what a server does without being asked, for as long as each of it is due once. */
async function comeRound(server: BootstrappedServer): Promise<void> {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  try {
    const stop = await server.app.start();
    await vi.advanceTimersByTimeAsync(EVERY_SWEEP_MS);
    await stop();
  } finally {
    vi.useRealTimers();
  }
}

const WAITING = { sessions: [{ session_id: "one", auto_start: false }] };

/** The probes, one of which finds old recordings in `directory`. */
export const sweepProbes = (directory: string): Record<string, () => AuthProbe> => ({
  session_idle_timeout_s: () => ({
    given: { ...WAITING, auth: { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN } },
    set: { session_idle_timeout_s: 100 },
    ask: async (server) => {
      const worker = await joinWorker(server.hub, "one");
      must(server.hub.registry.get("one"), "a worker").lastActivityAt -= 200;
      await comeRound(server);
      return worker.closed?.code;
    },
    answers: [undefined, 1000],
  }),
  session_retention_s: () => ({
    given: WAITING,
    set: { session_retention_s: 100 },
    ask: async (server) => {
      server.registry.setState("one", { lifecycle_state: "stopped", stopped_at: Date.now() / 1000 - 200 });
      await comeRound(server);
      return server.registry.size;
    },
    answers: [1, 0],
  }),
  "recording.retention_s": () => ({
    given: { ...WAITING, recording: { directory } },
    set: { recording: { retention_s: 100 } },
    ask: async (server) => {
      const old = join(directory, "old.jsonl");
      writeFileSync(old, "{}\n");
      utimesSync(old, Date.now() / 1000 - 200, Date.now() / 1000 - 200);
      await comeRound(server);
      return readdirSync(directory).includes("old.jsonl");
    },
    answers: [true, false],
  }),
});
