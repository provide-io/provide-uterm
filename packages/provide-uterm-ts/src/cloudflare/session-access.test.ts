//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, describe, expect, it, vi } from "vitest";
import { ENV, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { hashToken } from "../tunnel/index.ts";
import { type Caller, callerOf, configFromEnv, mayChange, mayRead, type SessionMeta } from "./index.ts";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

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

describe("a guest who also signed in", () => {
  it("is a guest and nobody else while that cannot be verified", async () => {
    await stubWorkerd();
    const jwt = { ...configFromEnv(ENV).jwt, jwks_url: "https://down.example.test/jwks" };
    const asked = request("/", {
      token: await tokenFor("ann", ["admin"]),
      headers: { Cookie: "uterm_tunnel_s1=guest" },
    });
    const context = { workerId: "s1", jwt, shareTokenHash: hashToken("guest"), owner: "ann" };
    expect(await callerOf(asked, context)).toEqual({ guest: true, role: "viewer", subject: undefined, admin: false });
  });
});
