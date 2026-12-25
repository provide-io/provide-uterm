//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { type Caller, mayChange, mayRead, type SessionMeta } from "./index.ts";

const viewer = (subject?: string): Caller => ({ role: "viewer", subject, guest: false, admin: false });
const sessionOf = (owner: unknown): SessionMeta => ({ owner, visibility: "private" }) as SessionMeta;

describe("a session's owner", () => {
  it("is nobody else, and no guest of a session that has none", () => {
    expect(mayRead(viewer("ann"), sessionOf("ann"))).toBe(true);
    expect(mayChange(viewer("ann"), sessionOf("ann"))).toBe(true);
    for (const [subject, owner] of [
      ["bob", "ann"],
      [undefined, "ann"],
      [undefined, undefined],
      [undefined, null],
    ]) {
      const caller = viewer(subject ?? undefined);
      expect(mayRead(caller, sessionOf(owner))).toBe(false);
      expect(mayChange(caller, sessionOf(owner))).toBe(false);
    }
  });
});
