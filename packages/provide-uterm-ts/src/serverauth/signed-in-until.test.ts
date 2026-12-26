//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Until when a sign-in is good, by the corpus of the reference. */

import { describe, expect, it } from "vitest";
import { JWT_SECRET } from "../testing/jwt-auth.ts";
import { WITHDRAWN } from "../testing/withdrawn.ts";
import { type AuthSettings, encodeJwt, principalFromJwtToken } from "./index.ts";

const SETTINGS: AuthSettings = {
  jwt_public_key_pem: JWT_SECRET,
  jwt_algorithms: ["HS256"],
  jwt_issuer: "i",
  jwt_audience: "a",
  jwt_roles_claim: "roles",
  jwt_scopes_claim: "scope",
  jwt_tenant_claim: "tenant_id",
  clock_skew_seconds: 0,
};

describe("a sign-in with a JWT", () => {
  it.each(WITHDRAWN.sign_ins)("with exp $exp and $clock_skew_seconds s to spare", (row) => {
    const { exp, clock_skew_seconds, good_until: goodUntil } = row;
    const settings = { ...SETTINGS, clock_skew_seconds };
    const token = encodeJwt({ sub: "alice", iss: "i", aud: "a", exp }, JWT_SECRET);
    const at = (now: number) => principalFromJwtToken(token, settings, () => now);
    const until = at(1).signed_in_until as number;
    if (goodUntil === null) {
      expect(until).toBeGreaterThanOrEqual(2 ** 53);
      return;
    }
    expect(until).toBe(goodUntil);
    // To the moment when it opens nothing more.
    expect(at(until - 0.5).signed_in_until).toBe(until);
    expect(() => at(until)).toThrow("Signature has expired");
  });
});
