//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is still known of a server's state once another one has started in its place. */

import { existsSync } from "node:fs";
import { join } from "node:path";
import { vi } from "vitest";
import { SqliteControlPlane, transact } from "../controlplane/index.ts";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";

const TOKEN = { tokenValue: "t", sessionId: "s", role: "viewer", createdAt: 0, expiresAt: 100 };
const DAY_S = 86_400;

/** Whether a token that was good until long ago is still there after the server ran for two hours. */
async function isKept(server: BootstrappedServer, databaseUrl: string): Promise<boolean> {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  try {
    const stop = await server.app.start();
    await vi.advanceTimersByTimeAsync(7_200_000);
    await stop();
  } finally {
    vi.useRealTimers();
  }
  const plane = new SqliteControlPlane({ databaseUrl });
  try {
    return (await transact(plane, (tx) => tx.tokens.getResumeToken(TOKEN.tokenValue))) !== undefined;
  } finally {
    await plane.close();
  }
}

/** The probes, whose databases are in `directory`. */
export function controlPlaneProbes(directory: string): Record<string, () => AuthProbe> {
  /** A server over the database `name`, with a token in it that expired `overdueS` seconds ago. */
  const keeping = (name: string, overdueS: number): Pick<AuthProbe, "given" | "ask"> => {
    const databaseUrl = join(directory, name);
    return {
      given: { control_plane: { backend: "sqlite", database_url: databaseUrl } },
      ask: async (server) => {
        const plane = new SqliteControlPlane({ databaseUrl });
        await plane.migrate();
        const record = { ...TOKEN, expiresAt: Date.now() / 1000 - overdueS };
        await transact(plane, (tx) => tx.tokens.createResumeToken(record));
        await plane.close();
        return isKept(server, databaseUrl);
      },
    };
  };
  const started =
    (file: string) =>
    async (server: BootstrappedServer): Promise<boolean> => {
      await (await server.app.start())();
      return existsSync(file);
    };
  return {
    "control_plane.backend": () => {
      const file = join(directory, "backend.db");
      return {
        given: { control_plane: { database_url: file } },
        set: { control_plane: { backend: "sqlite" } },
        ask: started(file),
        answers: [false, true],
      };
    },
    "control_plane.database_url": () => {
      const [usual, other] = [join(directory, "usual.db"), join(directory, "other.db")];
      return {
        given: { control_plane: { backend: "sqlite", database_url: usual } },
        set: { control_plane: { database_url: other } },
        ask: started(other),
        answers: [false, true],
      };
    },
    "control_plane.reap_interval_s": () => ({
      ...keeping("interval.db", 8 * DAY_S),
      set: { control_plane: { reap_interval_s: 7201 } },
      answers: [false, true],
    }),
    "control_plane.reap_retention_s": () => ({
      ...keeping("retention.db", DAY_S),
      set: { control_plane: { reap_retention_s: 3600 } },
      answers: [true, false],
    }),
  };
}
