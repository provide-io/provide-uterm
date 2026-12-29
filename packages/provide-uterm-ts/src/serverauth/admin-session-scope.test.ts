//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { canMutateSession, canReadSession, isAdmin } from "../server/authorization.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  type AuthSettings,
  anonymousPrincipal,
  encodeJwt,
  JwtError,
  principalFromJwtToken,
  resolveJwtPrincipal,
} from "./index.ts";

interface ScopeCase {
  name: string;
  claims: Record<string, unknown>;
  refused: boolean;
  scope: string | null;
}

const cases = loadGolden<{ admin_session_scope: ScopeCase[] }>("security_identity_golden.json").admin_session_scope;

/** A lookup over a plain record, which is what `Headers` gives. */
function lookup(values: Record<string, string>): { get(name: string): string | null } {
  return { get: (name) => values[name] ?? null };
}

const NOW = 1_700_000_000;
const now = (): number => NOW;

const JWT_SETTINGS: AuthSettings = {
  jwt_public_key_pem: "a-secret-long-enough-to-sign-with-it", // pragma: allowlist secret
  jwt_algorithms: ["HS256"],
  jwt_issuer: "issuer",
  jwt_audience: "audience",
  jwt_roles_claim: "roles",
  jwt_scopes_claim: "scope",
  jwt_tenant_claim: "tenant_id",
  clock_skew_seconds: 0,
};

/** A valid admin token carrying `claims` besides. */
function adminToken(claims: Record<string, unknown>): string {
  const standard = { sub: "alice", exp: NOW + 60, iss: "issuer", aud: "audience", roles: ["admin"] };
  return encodeJwt({ ...standard, ...claims }, JWT_SETTINGS.jwt_public_key_pem as string);
}

describe("the claim confining an admin to one session", () => {
  it.each(cases)("$name", ({ claims, refused, scope }) => {
    const token = adminToken(claims);
    if (refused) {
      expect(() => principalFromJwtToken(token, JWT_SETTINGS, now)).toThrow(
        new JwtError("ValueError", "invalid admin_session_scope claim"),
      );
      expect(resolveJwtPrincipal(lookup({ authorization: `Bearer ${token}` }), JWT_SETTINGS, now)).toEqual(
        anonymousPrincipal(),
      );
      return;
    }
    expect(principalFromJwtToken(token, JWT_SETTINGS, now).admin_session_scope).toBe(scope);
  });

  it("holds the admin to that session", () => {
    const principal = principalFromJwtToken(adminToken({ admin_session_scope: "mine" }), JWT_SETTINGS, now);
    const session = { session_id: "mine", owner: null, visibility: "private", connector_type: "shell" };
    expect(isAdmin(principal)).toBe(false);
    expect(canMutateSession(principal, session, "session.control.delete")).toBe(true);
    expect(canMutateSession(principal, { ...session, session_id: "other" }, "session.control.delete")).toBe(false);
    expect(canReadSession(principal, { ...session, session_id: "other" })).toBe(false);
  });
});
