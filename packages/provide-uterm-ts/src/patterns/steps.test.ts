//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { parsePattern } from "./parser.ts";
import { CostlyPatternError, checkSteps } from "./steps.ts";

/** What the reference says of some that no corpus has: whether they may take too long. */
const COSTLY: readonly (readonly [pattern: string, isCostly: boolean])[] = [
  ["[a-é]*[é-ü]", false],
  ["[à-ü]*:x", false],
  ["(a)?(?(1)b)", false],
  ["(a)?.*(?(1)b*).*x", true],
  ["(?m)^(ab)\\1", false],
  ["(?m)^(a)\\1", false],
  ["^(a+)\\1x", false],
  ["(?m)^(a+)\\1x", true],
];

describe("counting the steps of a search", () => {
  it.each(COSTLY)("judges %j as the reference does: %s", (pattern, isCostly) => {
    const check = () => checkSteps(parsePattern(pattern));
    if (isCostly) {
      expect(check).toThrow(new CostlyPatternError("may take too long"));
    } else {
      expect(check).not.toThrow();
    }
  });
});
