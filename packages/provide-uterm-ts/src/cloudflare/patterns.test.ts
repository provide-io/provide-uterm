//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { requireFilter } from "./session-access.ts";

const golden = loadGolden<{ max_length: number; patterns: Array<{ pattern: string; problem?: string }> }>(
  "cfpatterns_golden.json",
);

describe("a pattern to choose events by", () => {
  it.each(golden.patterns)("is taken or not: $pattern", ({ pattern, problem }) => {
    const take = () => requireFilter(pattern, golden.max_length);
    if (problem === undefined) {
      expect(take()).toBeDefined();
    } else {
      expect(take).toThrow(expect.objectContaining({ status: 422, message: `invalid pattern: ${problem}` }));
    }
  });
});
