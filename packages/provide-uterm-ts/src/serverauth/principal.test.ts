//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a principal is made of, where the reference's vectors say nothing. */

import { generateKeyPairSync } from "node:crypto";
import { describe, expect, it } from "vitest";
import { encodeJwt, JwtError } from "./jwt.ts";
import {
  type AuthSettings,
  applyCfAccessTeamDomain,
  extractBearerToken,
  principalFromJwtToken,
  resolveJwtPrincipal,
} from "./principal.ts";
import { type PublishedKey, publishedKey } from "./signature-key.ts";

const NOW = 1000;
const SETTINGS: AuthSettings = {
  jwt_public_key_pem: "a secret",
  jwt_algorithms: ["HS256"],
  jwt_issuer: "us",
  jwt_audience: "here",
  jwt_roles_claim: "roles",
  jwt_scopes_claim: "scope",
  jwt_tenant_claim: "tenant_id",
  clock_skew_seconds: 0,
};
const token = (
  claims: object,
  secret = "a secret", // pragma: allowlist secret
) => encodeJwt({ sub: "alice", iss: "us", aud: "here", exp: NOW + 1, ...claims }, secret);
const principal = (claims: object, settings: Partial<AuthSettings> = {}) =>
  principalFromJwtToken(token(claims), { ...SETTINGS, ...settings }, () => NOW);

describe("the key a token is verified with", () => {
  const unset = new JwtError("ValueError", "jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode");

  it.each(["", " ", "\t\n"])("is none when it is blank, whoever signed with that: %j", (key) => {
    const signed = token({}, key || " ");
    expect(() => principalFromJwtToken(signed, { ...SETTINGS, jwt_public_key_pem: key }, () => NOW)).toThrow(unset);
  });

  it("may be a member of a key set", () => {
    const key = publishedKey({
      kty: "oct",
      k: Buffer.from("a secret").toString("base64url"),
      kid: "k",
    }) as PublishedKey;
    expect(principalFromJwtToken(token({}), SETTINGS, () => NOW, key).subject_id).toBe("alice");
  });

  it("allows no algorithm of secrets when it is a public one", () => {
    const { publicKey } = generateKeyPairSync("ed25519", { publicKeyEncoding: { type: "spki", format: "pem" } });
    const settings = { ...SETTINGS, jwt_public_key_pem: publicKey, jwt_algorithms: ["HS256", "EdDSA"] };
    const signed = token({}, publicKey);
    expect(() => principalFromJwtToken(signed, settings, () => NOW)).toThrow("The specified alg value is not allowed");
    // The others stay: this one is refused for its signature.
    const [, claims] = signed.split(".");
    const other = `${Buffer.from('{"alg":"EdDSA"}').toString("base64url")}.${claims}.`;
    expect(() => principalFromJwtToken(other, settings, () => NOW)).toThrow("Signature verification failed");
  });
});

describe("a claim below others", () => {
  const rolesOf = (claims: object, jwt_roles_claim: string) => [...principal(claims, { jwt_roles_claim }).roles];

  it.each([
    [{ custom: { roles: ["admin"] } }, "custom.roles", "admin"],
    [{ custom: { "a.roles": ["admin"] } }, "custom.a.roles", "admin"],
    [{ "": { roles: ["admin"] } }, ".roles", "admin"],
    [{ "custom.roles": ["admin"], custom: { roles: ["operator"] } }, "custom.roles", "admin"],
    // What is not there, or has nothing below it, says nothing.
    [{}, "custom.roles", "viewer"],
    [{ custom: null }, "custom.roles", "viewer"],
    [{ custom: "roles" }, "custom.roles", "viewer"],
    [{ custom: [["admin"]] }, "custom.0", "viewer"],
    [{ role: { roles: ["admin"] } }, "roles", "viewer"],
  ])("in %j is what %s names: %s", (claims, name, role) => {
    expect(rolesOf(claims, name)).toEqual([role]);
  });
});

describe("a token's time", () => {
  it.each([
    [0, NOW, false],
    [5.9, NOW - 4, true],
    [5.9, NOW - 5, false],
    // A skew below zero does not make its life shorter.
    [-5, NOW + 1, true],
  ])("with a skew of %d and an end at %d", (clock_skew_seconds, exp, holds) => {
    const made = () => principal({ exp }, { clock_skew_seconds }).subject_id;
    if (holds) {
      expect(made()).toBe("alice");
    } else {
      expect(made).toThrow("Signature has expired");
    }
  });
});

describe("a bearer token", () => {
  const read = (authorization: string | null) => extractBearerToken({ get: () => authorization });

  it.each([
    [null, undefined],
    ["", undefined],
    ["null", undefined],
    ["bearer", undefined],
    ["bearerx", undefined],
    ["not bearer abc", undefined],
    ["BEARER abc", "abc"],
    [" Bearer  a\tb \n", "a\tb"],
    ["Bearer a\nb", "a\nb"],
  ])("in %j is %j", (header, expected) => expect(read(header)).toBe(expected));

  it("that is missing makes nobody of the caller", () => {
    expect(resolveJwtPrincipal({ get: () => null }, SETTINGS, () => NOW).subject_id).toBe("anonymous");
  });
});

describe("the team domain of Cloudflare Access", () => {
  const applied = (auth: Record<string, unknown>) => {
    applyCfAccessTeamDomain(auth);
    return [auth.jwt_jwks_url, auth.jwt_issuer];
  };
  const TEAM = ["https://team.cloudflareaccess.com/cdn-cgi/access/certs", "https://team.cloudflareaccess.com"];

  it.each([" https://team.cloudflareaccess.com ", "http://team", "team /login", " team.cloudflareaccess.com/a/b"])(
    "is found in %j",
    (cf_access_team_domain) => expect(applied({ cf_access_team_domain })).toEqual(TEAM),
  );

  it("is only what stands at the end", () => {
    expect(applied({ cf_access_team_domain: "team.cloudflareaccess.com.example" })[1]).toBe(
      "https://team.cloudflareaccess.com.example.cloudflareaccess.com",
    );
    expect(applied({ cf_access_team_domain: "a-https://team" })[1]).toBe("https://a-https:.cloudflareaccess.com");
  });

  it("fills what is blank", () => {
    expect(applied({ cf_access_team_domain: "team", jwt_jwks_url: " ", jwt_issuer: "\t" })).toEqual(TEAM);
  });
});
