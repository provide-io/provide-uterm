//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { defineConfig, mergeConfig } from "vitest/config";
import whole from "./vitest.config.ts";

/** Every test, for Stryker, which runs them in threads and not in processes. */
export default mergeConfig(
  whole,
  defineConfig({
    test: {
      setupFiles: ["src/testing/in-a-thread.ts"],
      // Per-test instrumentation makes large fixtures slower on shared runners.
      // Stryker still enforces its own deadline for each mutation.
      testTimeout: 20_000,
    },
  }),
);
