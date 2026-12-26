//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { configDefaults, defineConfig, mergeConfig } from "vitest/config";
import whole from "./vitest.config.ts";

/**
 * Tests of what a process has once and a thread cannot change: its umask, and
 * where its home is. Stryker runs every test in threads, and mutates nothing
 * when one of them fails before it has.
 */
export const NEEDS_A_PROCESS = [
  "src/capturestate/files.test.ts",
  "src/cli/share-command.test.ts",
  "src/cli/ssh-key.test.ts",
  "src/cli/watch-command.test.ts",
  "src/server/capture-state.test.ts",
  "src/server/connect/capture.test.ts",
  "src/server/pam/index.test.ts",
  "src/server/pam/listener.test.ts",
  "src/server/setting-applied.test.ts",
];

export default mergeConfig(
  whole,
  defineConfig({ test: { exclude: [...configDefaults.exclude, ...NEEDS_A_PROCESS] } }),
);
