//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ENV, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { configFromEnv, type JwtConfig, requirePrincipal } from "./index.ts";

const { jwt } = configFromEnv(ENV);

beforeEach(stubWorkerd);
afterEach(() => vi.unstubAllGlobals());

describe("who a request is from", () => {
  it("is whom its token names", async () => {
    const token = await tokenFor("user-1", ["operator"]);
    const { principal, refusal } = await requirePrincipal(request("/", { token }), jwt);
    expect(principal).toMatchObject({ subjectId: "user-1" });
    expect(refusal).toBeUndefined();
  });

  it("is nobody without a token", async () => {
    const { refusal } = await requirePrincipal(request("/"), jwt);
    expect(refusal?.status).toBe(401);
    expect(await refusal?.json()).toEqual({ error: "authentication required" });
  });

  it("is nobody with one that is not good, and is told why", async () => {
    const token = await tokenFor("user-1", ["admin"], { aud: "another" });
    const { refusal } = await requirePrincipal(request("/", { token }), jwt);
    expect(refusal?.status).toBe(401);
    expect(await refusal?.json()).toEqual({ error: "invalid token", detail: expect.stringMatching(/./) });
  });

  it("is not decided when the check itself fails", async () => {
    const broken = {
      get jwks_url(): string {
        throw new Error("no settings");
      },
    } as unknown as JwtConfig;
    await expect(requirePrincipal(request("/", { token: "x.y.z" }), broken)).rejects.toThrow("no settings");
  });
});
