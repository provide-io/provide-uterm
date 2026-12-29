//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";

describe("a table", () => {
  it("has to have rows", () => {
    const none: number[] = [];
    expect(() => it.each(none)("%i", () => undefined)).toThrow("a table without rows asks nothing");
    expect(() => describe.each(none)("%i", () => undefined)).toThrow("a table without rows asks nothing");
  });

  it.each([[1, 2]])("that has some gives them to its test: %i, %i", (one, two) => {
    expect([one, two]).toEqual([1, 2]);
  });
});
