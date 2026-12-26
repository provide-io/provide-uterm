//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { randomBytes } from "node:crypto";
import { describe, expect, it } from "vitest";
import { seal, unseal } from "./invitations.ts";

const secret = () => randomBytes(32).toString("base64url");

describe("a token that is sealed with an invitation", () => {
  it("is opened by that invitation alone", () => {
    const [token, invitation] = [secret(), secret()];
    const sealed = seal(token, invitation);
    expect(sealed).not.toContain(token);
    expect(unseal(sealed, invitation)).toBe(token);
    expect(unseal(sealed, secret())).not.toBe(token);
    expect(seal(token, secret())).not.toBe(sealed);
  });

  it("is what the Python Worker makes of it", () => {
    expect(seal("token", "invitation")).toBe("DIWIlKI=");
    expect(seal("a token", "welcome")).toMatch(/^[\w-]{10}==$/);
  });

  it("may have letters that stand for others in another alphabet", () => {
    const all = Array.from({ length: 50 }, (_, index) => seal("t".repeat(64), `welcome ${index}`));
    expect(all.join("")).toMatch(/-.*_|_.*-/);
    expect(all.join("")).toMatch(/^[\w=-]+$/);
    expect(all.map((sealed, index) => unseal(sealed, `welcome ${index}`))).toEqual(all.map(() => "t".repeat(64)));
  });

  it("stays covered to its end", () => {
    expect(() => seal("t".repeat(65), "welcome")).toThrow("the token is too long to be sealed");
  });

  it.each([
    undefined,
    null,
    7,
    "",
    "a",
    "\u00e9",
    "a-token-that-was-never-sealed",
    seal("t".repeat(64), "x").repeat(2),
  ])("is none when it was never sealed: %j", (stored) => {
    const opened = unseal(stored, "welcome");
    expect(opened).not.toBe(stored || "none");
    // What is no text is no token, however it is opened.
    expect(opened.length).toBeLessThanOrEqual(typeof stored === "string" ? 64 : 0);
  });
});
