//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A public key is no secret: a token "signed" with its text proves nothing. */

import { describe, expect, it } from "vitest";
import { type AuthSettings, encodeJwt, JwtError, principalFromJwtToken } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";

interface KeyCase {
  key: string;
  algorithms: string[] | null;
  startup: "accepted" | "refused";
  signed: string;
  token: string;
  outcome: "accepted" | "refused";
}

/** A token under an Edwards or elliptic curve key, configured as a PEM. */
interface KindCase {
  pem: string;
  algorithms: string[];
  signed: string;
  token: string;
}

const { jwt_key_confusion: golden, jwt_key_kinds: kinds } = loadGolden<{
  jwt_key_confusion: { now: number; keys: Record<string, string>; cases: KeyCase[] };
  jwt_key_kinds: { now: number; pems: Record<string, string>; cases: KindCase[]; jwks_cases: unknown[] };
}>("security_identity_golden.json");

/** What `auth.jwt_algorithms` is when a config does not say. */
const DEFAULT_ALGORITHMS = ["HS256"];

function settings(key: string, algorithms: readonly string[]): AuthSettings {
  return {
    jwt_public_key_pem: key,
    jwt_algorithms: algorithms,
    jwt_issuer: "provide-uterm",
    jwt_audience: "provide-uterm-server",
    jwt_roles_claim: "roles",
    jwt_scopes_claim: "scope",
    jwt_tenant_claim: "tenant_id",
    clock_skew_seconds: 0,
  };
}

const CONFUSION =
  "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric algorithms or an asymmetric " +
  "verification key (PEM public key / JWKS URL). Accepting both enables JWT algorithm-confusion forgery — use only " +
  "HMAC or only asymmetric algorithms.";

const start = (key: string, algorithms: readonly string[] | null) =>
  bootstrapServer({
    document: {
      auth: {
        ...JWT_AUTH,
        jwt_public_key_pem: key,
        ...(algorithms === null ? {} : { jwt_algorithms: algorithms }),
      },
    },
  });

describe("a key and the algorithms it is configured with", () => {
  it("has every row", () => {
    expect(golden.cases).toHaveLength(576);
  });

  it.each(golden.cases)("$key, $algorithms, signed $signed", (row) => {
    const key = golden.keys[row.key] as string;
    const verify = () =>
      principalFromJwtToken(row.token, settings(key, row.algorithms ?? DEFAULT_ALGORITHMS), () => golden.now);
    // HS256 is all this server verifies; a token signed any other way is one
    // it cannot check, and refuses.
    if (row.outcome === "accepted" && row.signed.startsWith("HS256")) {
      const principal = verify();
      expect([principal.subject_id, [...principal.roles]]).toEqual(["mallory", ["admin"]]);
    } else {
      expect(verify).toThrow(JwtError);
    }
  });

  it.each(golden.cases.filter((row) => row.signed === "none"))("$key, $algorithms, at startup", (row) => {
    const key = golden.keys[row.key] as string;
    if (row.startup === "accepted" && row.algorithms === null) {
      expect(() => start(key, null)).not.toThrow();
      return;
    }
    // A pairing the reference starts with is refused all the same, for naming
    // what this server does not verify.
    expect(() => start(key, row.algorithms)).toThrow(ServerBootstrapError);
    expect(() => start(key, row.algorithms)).toThrow(
      row.startup === "accepted" ? /^auth\.jwt_algorithms: the TypeScript server/ : CONFUSION,
    );
  });
});

describe("a key of a curve", () => {
  it("has every row", () => {
    expect([kinds.cases.length, kinds.jwks_cases.length]).toEqual([48, 114]);
  });

  // No algorithm of such a key is verified here, so it makes nobody anybody,
  // and a server told to accept one does not start.
  it.each(kinds.cases)("$pem, $algorithms, signed $signed", ({ pem, algorithms, token }) => {
    const key = kinds.pems[pem] as string;
    expect(() => principalFromJwtToken(token, settings(key, algorithms), () => kinds.now)).toThrow(JwtError);
    expect(() => start(key, algorithms)).toThrow(/^auth\.jwt_algorithms: the TypeScript server/);
  });
});

const RSA = golden.keys.rsa as string;
const SSH = golden.keys["ssh-rsa"] as string;

describe("what is taken for a public key", () => {
  it.each([
    ["an ssh key", SSH],
    ["an ssh key after whitespace", `\n ${SSH}`],
    ["an ssh key after a separator only Python calls whitespace", `\x1c\x85${SSH}`],
    ["a DSA ssh key", `ssh-dss ${"A".repeat(40)}`],
    ["an ed25519 ssh key", `ssh-ed25519\t${"A".repeat(40)}`],
    ["an ecdsa ssh key", `ecdsa-sha2-nistp256 ${"A".repeat(40)}`],
    ["a security key", `sk-ssh-ed25519@openssh.com ${"A".repeat(40)}`],
    ["an ecdsa security key", `sk-ecdsa-sha2-nistp256@openssh.com ${"A".repeat(40)}`],
    ["a PEM", RSA],
    ["a PEM after a comment", `the key:\n${RSA}`],
    ["a PEM without its end", RSA.slice(0, RSA.indexOf("-----END"))],
    ["an SSH2 header", RSA.replaceAll("-----", "---- ")],
  ])("%s", (_name, key) => {
    const token = encodeJwt(
      { sub: "mallory", roles: ["admin"], exp: golden.now + 60, iss: "provide-uterm", aud: "provide-uterm-server" },
      key,
    );
    for (const algorithms of [["HS256"], ["RS256", "HS256"]]) {
      expect(() => principalFromJwtToken(token, settings(key, algorithms), () => golden.now)).toThrow(
        new JwtError("InvalidAlgorithmError", "The specified alg value is not allowed"),
      );
    }
    expect(() => start(key, null)).toThrow(new ServerBootstrapError(CONFUSION));
  });

  it.each([
    "s".repeat(40),
    `my-ssh-rsa ${"s".repeat(40)}`,
    `ssh-tunnel-${"s".repeat(40)}`,
    `ssh-rsa${"s".repeat(40)}`,
    `ecdsa-sha2-nistp ${"s".repeat(40)}`,
    `sk-ssh- ${"s".repeat(40)}`,
    `--- BEGIN ${"s".repeat(40)}`,
    `-----BEGIN${"s".repeat(40)}`,
  ])("not the shared secret %j", (secret) => {
    const token = encodeJwt(
      { sub: "alice", exp: golden.now + 60, iss: "provide-uterm", aud: "provide-uterm-server" },
      secret,
    );
    expect(principalFromJwtToken(token, settings(secret, ["HS256"]), () => golden.now).subject_id).toBe("alice");
    expect(() => start(secret, null)).not.toThrow();
  });
});

describe("a secret of nothing but whitespace", () => {
  it.each([" ", "\t\n", " ".repeat(40), "\x1c\x85"])("is none: %j", (blank) => {
    const token = encodeJwt(
      { sub: "mallory", roles: ["admin"], exp: golden.now + 60, iss: "provide-uterm", aud: "provide-uterm-server" },
      blank,
    );
    expect(() => principalFromJwtToken(token, settings(blank, ["HS256"]), () => golden.now)).toThrow(
      new JwtError("ValueError", "jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode"),
    );
    expect(() => start(blank, null)).toThrow(
      new ServerBootstrapError("configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'"),
    );
  });
});
