//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { intOr } from "./numbers.ts";

describe("a number that a caller gives", () => {
  it.each([
    ["12", 12],
    [12.9, 12],
    ["5", 10],
    [99, 20],
    ["9".repeat(400), 20],
    ["soon", 15],
    [null, 15],
    [Number.POSITIVE_INFINITY, 15],
  ])("%s is %i between 10 and 20", (value, expected) => {
    expect(intOr(15, value, { min: 10, max: 20 })).toBe(expected);
  });

  it("is one that can be counted to", () => {
    expect(intOr(0, "99999999999999999999")).toBe(2 ** 53 - 1);
    expect(intOr(0, "-99999999999999999999")).toBe(-(2 ** 53) + 1);
  });
});
