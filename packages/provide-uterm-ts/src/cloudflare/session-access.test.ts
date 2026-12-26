//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, describe, expect, it, vi } from "vitest";
import { ENV, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { hashToken } from "../tunnel/index.ts";
import {
  type Caller,
  callerOf,
  configFromEnv,
  mayChange,
  mayRead,
  type SessionAuthContext,
  SessionEntry,
  sessionAuthContext,
} from "./index.ts";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const NOBODY: Caller = {
  role: "viewer",
  name: undefined,
  owner: false,
  guest: false,
  admin: false,
  there: true,
  outsider: false,
  visitor: expect.anything(),
};

const contextOf = (owner?: string, tenantId?: string): SessionAuthContext => ({
  ...sessionAuthContext("s1", configFromEnv(ENV), new SessionEntry(undefined), {
    owner: owner ?? null,
    visibility: "private",
  }),
  tenantId,
});

const callerWith = async (context: SessionAuthContext, ...who: Parameters<typeof tokenFor>): Promise<Caller> =>
  await callerOf(request("/", { token: await tokenFor(...who) }), () => context);

describe("a session's owner", () => {
  it("is nobody else, and no guest of a session that has none", async () => {
    await stubWorkerd();
    const ann = await callerWith(contextOf("ann"), "ann", ["viewer"]);
    expect(ann).toEqual({ ...NOBODY, role: "operator", name: "/ann", owner: true });
    expect([mayRead(ann, { visibility: "private" }), mayChange(ann)]).toEqual([true, true]);
    for (const caller of [
      await callerWith(contextOf("ann"), "bob", ["viewer"]),
      await callerWith(contextOf(), "ann", ["viewer"]),
      await callerOf(request("/"), () => contextOf("ann")),
    ]) {
      expect([mayRead(caller, { visibility: "private" }), mayChange(caller)]).toEqual([false, false]);
    }
  });

  it("is one of its tenant, whose namesakes are outsiders", async () => {
    await stubWorkerd();
    const context = contextOf("ann", "acme");
    const own = { tenant_id: "acme" };
    expect(await callerWith(context, "ann", ["viewer"], own)).toEqual({
      ...NOBODY,
      role: "operator",
      name: "acme/ann",
      owner: true,
    });
    expect(await callerWith(context, "ann", ["operator"])).toEqual({
      ...NOBODY,
      name: "/ann",
      outsider: true,
      there: false,
    });
    expect(await callerWith(context, "ann", ["admin"], { tenant_id: "globex" })).toEqual({
      ...NOBODY,
      name: "globex/ann",
      outsider: true,
      there: false,
    });
    expect(await callerWith(context, "root", ["admin"])).toEqual({
      ...NOBODY,
      role: "admin",
      name: "/root",
      admin: true,
    });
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
    expect(await callerOf(asked, () => context)).toEqual({ ...NOBODY, guest: true });
  });
});
