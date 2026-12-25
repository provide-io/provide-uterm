//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { defineConfig } from "vitest/config";

/** The scenarios that are played in a real workerd, apart from the unit tests. */
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/testing/workerd/*.scenario.ts"],
    fileParallelism: false,
    testTimeout: 60_000,
    hookTimeout: 90_000,
  },
});
