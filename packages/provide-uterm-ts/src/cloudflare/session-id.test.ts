//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { isAShell, namesASession, pathOf, unquote } from "./session-id.ts";

describe("what a session may be called", () => {
  it("is a word of any script, and no longer than a path has room for", () => {
    for (const id of ["s1", "a_b-c", "端末-1", "é", "Ⅷ", "٣", "a".repeat(200), `${"端".repeat(66)}ab`]) {
      expect([id, namesASession(id)]).toEqual([id, true]);
    }
    for (const id of ["", "a.b", "a b", "a/b", "x²", "½", "a\n", "a".repeat(201), "端".repeat(67)]) {
      expect([id, namesASession(id)]).toEqual([id, false]);
    }
  });
});

describe("a shell in the object", () => {
  it("is told by its name alone", () => {
    expect(["ushell-", "ushell-1", "ushell", "ushell_1", "my-ushell-1", "Ushell-1"].map(isAShell)).toEqual([
      true,
      true,
      false,
      false,
      false,
      false,
    ]);
  });
});

describe("the path that was asked for", () => {
  it("is what it was before it was encoded, once", () => {
    const path = "/tunnel/端末-1";
    expect(pathOf({ url: `https://x.example${encodeURI(path)}?a=%2F#b` })).toBe(path);
    expect(pathOf({ url: "https://x.example/a%2Fb%252F" })).toBe("/a/b%2F");
  });

  it("keeps what is no encoding", () => {
    expect(unquote("100%")).toBe("100%");
    expect(unquote("%zz%41%4")).toBe("%zzA%4");
    expect(unquote("%ff%41")).toBe("\ufffdA");
    expect(unquote("a+b")).toBe("a+b");
  });
});
