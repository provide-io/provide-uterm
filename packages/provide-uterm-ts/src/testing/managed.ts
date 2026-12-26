//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A manager with its API, for the tests of what it answers. */

import { onTestFinished } from "vitest";
import { createManagerApp, type ManagerApp } from "../manager/app.ts";
import type { ManagerConfig } from "../manager/config.ts";
import type { LauncherTiming } from "../manager/launcher.ts";
import type { ManagerOptions } from "../manager/plugins.ts";
import { type AskManager, askInProcess } from "../manager/tools.ts";
import { IDLE, placedIn, scratch } from "./manager.ts";
import { recording } from "./recording-logger.ts";

/** A manager with an API in front of it, as `config` and `options` would have it, and nothing it wrote is kept. */
export function managed(
  { config = {}, options = {}, timing = {} }: Partial<Managed> = {},
  directory = scratch(),
): { app: ManagerApp; ask: AskManager; events: ReturnType<typeof recording>["events"]; directory: string } {
  const { logger, events } = recording();
  const app = createManagerApp(
    { ...placedIn(directory), ...config },
    {
      logger,
      env: { PATH: process.env.PATH },
      workers: { default: { module: "worker.mjs" } },
      spawnCommand: IDLE,
      ...options,
    },
    { restartPollMs: 5, ...timing },
  );
  onTestFinished(() => app.manager.launcher.close());
  return { app, ask: askInProcess(app.manager), events, directory };
}

interface Managed {
  config: Partial<ManagerConfig>;
  options: ManagerOptions;
  timing: Partial<LauncherTiming>;
}
