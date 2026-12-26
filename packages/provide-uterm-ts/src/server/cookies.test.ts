//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The cookies a browser sends. */

import { describe, expect, it } from "vitest";
import { cookiesOf } from "./cookies.ts";

describe("a cookie header", () => {
  it.each([
    ["a=1; b=2", { a: "1", b: "2" }],
    [" a = 1 ;b=2=3", { a: "1", b: "2=3" }],
    // The later one, as the reference's framework has it.
    ["a=1; a=2", { a: "2" }],
    ["alone; a=", { "": "alone", a: "" }],
    [";; =", {}],
    ["", {}],
    ['a="1"; b="; c=""', { a: "1", b: '"', c: "" }],
    ['a="1; b=2"', { a: '"1', b: '2"' }],
    [String.raw`a="x\"y\\z\054\777"`, { a: 'x"y\\z,777' }],
    ["__proto__=x", { ["__proto__"]: "x" }],
  ])("%j", (header, cookies) => {
    expect([...cookiesOf(new Headers({ Cookie: header }))]).toEqual(Object.entries(cookies));
  });

  it("may be missing", () => expect(cookiesOf(new Headers()).size).toBe(0));
});
