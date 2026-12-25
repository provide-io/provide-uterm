//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which key a token may be verified with, and by which algorithm. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  CloudflareConfigError,
  configFromEnv,
  decodeJwt,
  defaultConfig,
  type JwtConfig,
  JwtValidationError,
} from "./index.ts";

interface Row {
  algorithms: string[] | null;
  signed: string;
  token: string;
  outcome: "accepted" | "refused";
}

const {
  jwt_key_confusion: pinned,
  jwks_key_confusion: published,
  jwt_key_kinds: kinds,
} = loadGolden<{
  jwt_key_confusion: {
    now: number;
    keys: Record<string, string>;
    cases: Array<Row & { key: string; startup: "accepted" | "refused" }>;
  };
  jwks_key_confusion: { now: number; keys: unknown[]; cases: Array<Row & { kid: string; with: string | null }> };
  jwt_key_kinds: {
    now: number;
    pems: Record<string, string>;
    cases: Array<Row & { pem: string }>;
    keys: unknown[];
    jwks_cases: Array<Row & { kid: string }>;
  };
}>("security_identity_golden.json");

const settings = (over: Partial<JwtConfig>): JwtConfig => ({
  ...defaultConfig().jwt,
  issuer: "provide-uterm",
  audience: "provide-uterm-server",
  ...over,
});

describe("a published key set", () => {
  const jwks = { get: async () => ({ keys: published.keys }) };

  it("has every row", () => {
    expect(published.cases).toHaveLength(60);
  });

  it.each(published.cases)("$kid, $algorithms, signed $signed with $with", async (row) => {
    const config = settings({ algorithms: row.algorithms as string[], jwks_url: "https://idp.invalid/jwks" });
    const answer = decodeJwt(row.token, config, { jwks, now: published.now });
    // RS256 is all this verifier implements, so no key, "oct" or not, makes an
    // HMAC good here.
    if (row.outcome === "accepted" && row.signed === "RS256") {
      await expect(answer).resolves.toEqual({ subjectId: "mallory", roles: ["admin"] });
    } else {
      await expect(answer).rejects.toThrow(JwtValidationError);
    }
  });
});

describe("a pinned key", () => {
  it("has every row", () => {
    expect(pinned.cases).toHaveLength(576);
  });

  it.each(pinned.cases)("$key, $algorithms, signed $signed", async (row) => {
    const pem = pinned.keys[row.key] as string;
    // An unset list is RS256 on a Worker and HS256 on the server the rows are from.
    const algorithms = row.algorithms ?? ["HS256"];
    const load = () =>
      configFromEnv({
        JWT_ALGORITHMS: algorithms.join(","),
        JWT_PUBLIC_KEY_PEM: pem,
        WORKER_BEARER_TOKEN: "K7fQ2xLm9pRt4vWy8zAb3cDe6gHj1kNq", // pragma: allowlist secret
      });
    if (row.startup === "accepted") {
      expect(load).not.toThrow();
    } else {
      expect(load).toThrow(CloudflareConfigError);
    }
    // Verification reads a key set only, so a pinned key makes nobody anybody.
    await expect(
      decodeJwt(row.token, settings({ algorithms, public_key_pem: pem }), { now: pinned.now }),
    ).rejects.toThrow(JwtValidationError);
  });
});

describe("a key of a curve", () => {
  const jwks = { get: async () => ({ keys: kinds.keys }) };

  it("has every row", () => {
    expect([kinds.cases.length, kinds.jwks_cases.length]).toEqual([48, 114]);
  });

  // RS256 is all this verifier implements, so none of them makes anybody somebody.
  it.each(kinds.jwks_cases)("published as $kid, $algorithms, signed $signed", async ({ algorithms, token }) => {
    const config = settings({ algorithms: algorithms as string[], jwks_url: "https://idp.invalid/jwks" });
    await expect(decodeJwt(token, config, { jwks, now: kinds.now })).rejects.toThrow(JwtValidationError);
  });

  it.each(kinds.cases)("pinned, $pem, $algorithms, signed $signed", async ({ pem, algorithms, token }) => {
    const config = settings({ algorithms: algorithms as string[], public_key_pem: kinds.pems[pem] as string });
    await expect(decodeJwt(token, config, { now: kinds.now })).rejects.toThrow(JwtValidationError);
  });
});
