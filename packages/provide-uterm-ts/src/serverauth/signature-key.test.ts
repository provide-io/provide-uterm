//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { constants, createHmac, generateKeyPairSync, type KeyObject, sign } from "node:crypto";
import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { decodeJwt, type JwtDecodeOptions, JwtError } from "./jwt.ts";
import { type PublishedKey, publishedKey, signatureHolds } from "./signature-key.ts";

type Outcome = "accepted" | "refused";
interface SetCase {
  kid: string;
  algorithms: string[];
  signed: string;
  token: string;
  outcome: Outcome;
}

const golden = loadGolden<{
  jwt_key_kinds: { now: number; keys: Record<string, unknown>[]; jwks_cases: SetCase[] };
  jwks_key_confusion: { now: number; keys: Record<string, unknown>[]; cases: SetCase[] };
}>("security_identity_golden.json");

const DATA = Buffer.from("header.payload");
const RSA = generateKeyPairSync("rsa", { modulusLength: 2048 });
const CURVES = { "P-256": "prime256v1", "P-384": "secp384r1", "P-521": "secp521r1", secp256k1: "secp256k1" };
const EC = Object.fromEntries(
  Object.entries(CURVES).map(([name, namedCurve]) => [name, generateKeyPairSync("ec", { namedCurve })]),
) as Record<keyof typeof CURVES, { publicKey: KeyObject; privateKey: KeyObject }>;
const ED = generateKeyPairSync("ed25519");
const ED448 = generateKeyPairSync("ed448");

const pem = (key: KeyObject, type: "spki" | "pkcs8" | "pkcs1" | "sec1" = "spki") =>
  key.export({ type, format: "pem" } as never) as unknown as string;
const PSS = (bits: number) => ({
  padding: constants.RSA_PKCS1_PSS_PADDING,
  saltLength: bits / 8,
});
const raw = (key: KeyObject) => ({ key, dsaEncoding: "ieee-p1363" as const });

describe("a key set the reference verified with", () => {
  it.each([
    ["kinds", golden.jwt_key_kinds.jwks_cases, golden.jwt_key_kinds, 114],
    ["confusion", golden.jwks_key_confusion.cases, golden.jwks_key_confusion, 60],
  ] as const)("%s: every row", (_name, cases, { keys, now }, count) => {
    expect(cases).toHaveLength(count);
    const published = keys.map(publishedKey);
    for (const { kid, algorithms, signed, token, outcome } of cases) {
      const key = published.find((one) => one?.id === kid);
      let found: Outcome = "refused";
      try {
        const options = { key: key as PublishedKey, algorithms, now: () => now, audience: "provide-uterm-server" };
        found = key !== undefined && decodeJwt(token, options).sub === "mallory" ? "accepted" : "refused";
      } catch (error) {
        expect(error).toBeInstanceOf(JwtError);
      }
      expect([kid, algorithms, signed, found]).toEqual([kid, algorithms, signed, outcome]);
    }
  });
});

describe("a signature", () => {
  const rows: [algorithm: string, key: string, made: Buffer][] = [
    ...[256, 384, 512].flatMap((bits): [string, string, Buffer][] => [
      [`HS${bits}`, "a secret", createHmac(`sha${bits}`, "a secret").update(DATA).digest()],
      [`RS${bits}`, pem(RSA.publicKey), sign(`sha${bits}`, DATA, RSA.privateKey)],
      [`PS${bits}`, pem(RSA.publicKey), sign(`sha${bits}`, DATA, { key: RSA.privateKey, ...PSS(bits) })],
    ]),
    ["RS256", pem(RSA.publicKey, "pkcs1"), sign("sha256", DATA, RSA.privateKey)],
    ["ES256", pem(EC["P-256"].publicKey), sign("sha256", DATA, raw(EC["P-256"].privateKey))],
    ["ES256K", pem(EC.secp256k1.publicKey), sign("sha256", DATA, raw(EC.secp256k1.privateKey))],
    ["ES384", pem(EC["P-384"].publicKey), sign("sha384", DATA, raw(EC["P-384"].privateKey))],
    ["ES512", pem(EC["P-521"].publicKey), sign("sha512", DATA, raw(EC["P-521"].privateKey))],
    ["ES521", pem(EC["P-521"].publicKey), sign("sha512", DATA, raw(EC["P-521"].privateKey))],
    ["EdDSA", pem(ED.publicKey), sign(null, DATA, ED.privateKey)],
    ["EdDSA", pem(ED448.publicKey), sign(null, DATA, ED448.privateKey)],
    // The public half of a private key is what its owner tells everybody.
    ["ES256", pem(EC["P-256"].privateKey, "pkcs8"), sign("sha256", DATA, raw(EC["P-256"].privateKey))],
    ["ES256", pem(EC["P-256"].privateKey, "sec1"), sign("sha256", DATA, raw(EC["P-256"].privateKey))],
    ["EdDSA", pem(ED.privateKey, "pkcs8"), sign(null, DATA, ED.privateKey)],
    ["EdDSA", `${pem(ED.privateKey, "pkcs8")}${pem(ED.publicKey)}`, sign(null, DATA, ED.privateKey)],
  ];

  it.each(rows)("holds for what it is of and nothing else: %s", (algorithm, key, made) => {
    expect(signatureHolds(algorithm, key, DATA, made)).toBe(true);
    expect(signatureHolds(algorithm, key, Buffer.from("other"), made)).toBe(false);
    expect(signatureHolds(algorithm, key, DATA, made.subarray(0, -1))).toBe(false);
    expect(signatureHolds(algorithm, key, DATA, Buffer.concat([made, Buffer.alloc(1)]))).toBe(false);
    expect(signatureHolds(algorithm, key, DATA, Buffer.alloc(0))).toBe(false);
  });

  it("is salted with as many bytes as its digest has", () => {
    const made = sign("sha256", DATA, { key: RSA.privateKey, ...PSS(512) });
    expect(signatureHolds("PS256", pem(RSA.publicKey), DATA, made)).toBe(false);
  });

  it("is refused by an algorithm nobody knows", () => {
    for (const name of ["none", "ES256k", "toString"]) {
      expect(() => signatureHolds(name, "a secret", DATA, DATA)).toThrow(
        new JwtError("InvalidAlgorithmError", "Algorithm not supported"),
      );
    }
  });
});

const field = (value: string | Buffer) => {
  const size = Buffer.alloc(4);
  size.writeUInt32BE(value.length);
  return Buffer.concat([size, Buffer.from(value)]);
};
const ssh = (name: string, ...fields: (string | Buffer)[]) =>
  `${name} ${Buffer.concat([name, ...fields].map(field)).toString("base64")} who@where`;
const part = (key: KeyObject, name: "n" | "e" | "x" | "y") =>
  Buffer.from(key.export({ format: "jwk" })[name] as string, "base64url");
const point = (key: KeyObject) => Buffer.concat([Buffer.from([4]), part(key, "x"), part(key, "y")]);

describe("an OpenSSH key", () => {
  const p256 = EC["P-256"].publicKey;
  const usual = {
    RS256: ssh("ssh-rsa", part(RSA.publicKey, "e"), part(RSA.publicKey, "n")),
    ES256: ssh("ecdsa-sha2-nistp256", "nistp256", point(p256)),
    ES384: ssh("ecdsa-sha2-nistp384", "nistp384", point(EC["P-384"].publicKey)),
    ES512: ssh("ecdsa-sha2-nistp521", "nistp521", point(EC["P-521"].publicKey)),
    EdDSA: ssh("ssh-ed25519", part(ED.publicKey, "x")),
  };

  it.each([
    ["RS256", () => sign("sha256", DATA, RSA.privateKey)],
    ["ES256", () => sign("sha256", DATA, raw(EC["P-256"].privateKey))],
    ["ES384", () => sign("sha384", DATA, raw(EC["P-384"].privateKey))],
    ["ES512", () => sign("sha512", DATA, raw(EC["P-521"].privateKey))],
    ["EdDSA", () => sign(null, DATA, ED.privateKey)],
  ] as const)("verifies %s", (algorithm, made) => {
    expect(signatureHolds(algorithm, usual[algorithm], DATA, made())).toBe(true);
    expect(signatureHolds(algorithm, usual[algorithm].replace(" ", " \t"), DATA, made())).toBe(true);
  });

  it.each([
    ["of another kind than it says", "ES256", usual.EdDSA.replace("ssh-ed25519", "ecdsa-sha2-nistp256")],
    ["on another curve than it says", "ES256", ssh("ecdsa-sha2-nistp256", "nistp384", point(p256))],
    ["on another curve than its point", "ES256", ssh("ecdsa-sha2-nistp384", "nistp384", point(p256))],
    ["on a curve nobody has", "ES256", ssh("ecdsa-sha2-nistp1", "nistp1", point(p256))],
    ["with half a point", "ES256", ssh("ecdsa-sha2-nistp256", "nistp256", Buffer.from([2, ...part(p256, "x")]))],
    ["without a point", "ES256", ssh("ecdsa-sha2-nistp256", "nistp256")],
    ["without a key", "EdDSA", ssh("ssh-ed25519")],
    ["cut short", "EdDSA", `ssh-ed25519 ${(usual.EdDSA.split(" ")[1] as string).slice(0, 40)}`],
    ["with nothing in it", "EdDSA", "ssh-ed25519 ="],
    ["with nothing behind its name", "EdDSA", "ssh-ed25519 "],
    ["behind whitespace", "RS256", ` ${usual.RS256}`],
  ])("is none: %s", (_name, algorithm, key) => {
    expect(() => signatureHolds(algorithm, key, DATA, Buffer.alloc(64))).toThrow(
      new JwtError("InvalidKeyError", "Could not parse the provided public key."),
    );
  });
});

describe("a text that is no key for an algorithm", () => {
  const none = new JwtError("InvalidKeyError", "Could not parse the provided public key.");

  it.each([
    ["a secret", "RS256", "a secret"],
    ["nothing", "ES256", ""],
    ["a damaged key", "RS256", pem(RSA.publicKey).replace(/\n.{20}/, "\n")],
    ["a private RSA key", "RS256", pem(RSA.privateKey, "pkcs8")],
    ["a private RSA key by its own name", "PS256", pem(RSA.privateKey, "pkcs1")],
    ["a key of another curve", "ES256", pem(EC.secp256k1.publicKey)],
    ["a key of another kind", "EdDSA", pem(EC["P-256"].publicKey)],
    ["a key that signs nothing", "EdDSA", pem(generateKeyPairSync("x25519").publicKey)],
    ["a key that is for PSS alone", "RS256", pem(generateKeyPairSync("rsa-pss", { modulusLength: 2048 }).publicKey)],
  ])("is refused: %s", (_name, algorithm, key) => {
    expect(() => signatureHolds(algorithm, key, DATA, Buffer.alloc(64))).toThrow(none);
  });

  const confused = /^The specified key is an asymmetric key/;
  it.each([
    ["nothing", "", /^HMAC key must not be empty\.$/],
    ["a public key", pem(RSA.publicKey), confused],
    ["the JSON of a key", '{"kty":"oct","k":"c2VjcmV0"}', /^The specified key looks like a JWK/],
    ["the JSON of a key set", '{"keys":[1,null,{"a":[{"kty":0}]}]}', /^The specified key looks like a JWK/],
  ])("is no secret either: %s", (_name, key, message) => {
    const made = createHmac("sha256", key).update(DATA).digest();
    expect(() => signatureHolds("HS256", key, DATA, made)).toThrow(message);
  });

  it.each(['"kty"', '["kty"]', '{"key":"kty"}', "1", "null"])("is a secret in JSON: %s", (key) => {
    expect(signatureHolds("HS256", key, DATA, createHmac("sha256", key).update(DATA).digest())).toBe(true);
  });
});

describe("a member of a key set", () => {
  const jwk = (key: KeyObject, more: object = {}) => ({ ...key.export({ format: "jwk" }), kid: "k", ...more });
  const RSA_JWK = jwk(RSA.publicKey);
  const P256 = jwk(EC["P-256"].publicKey);
  const OCT = { kty: "oct", k: "c2VjcmV0", kid: "k" };

  it.each([
    ["an RSA key", RSA_JWK],
    ["one that says what it is for", { ...RSA_JWK, use: "sig" }],
    ["one without a use", { ...RSA_JWK, use: null }],
    ["one that names an algorithm", { ...RSA_JWK, alg: "PS512" }],
    ["one whose algorithm is empty", { ...RSA_JWK, alg: "" }],
    ["one whose algorithm is null", { ...RSA_JWK, alg: null }],
    ["a curve", P256],
    ["a curve with the algorithm of another", { ...P256, alg: "ES512" }],
    ["a private key on a curve", jwk(EC["P-384"].privateKey)],
    ["a curve of Koblitz", jwk(EC.secp256k1.publicKey)],
    ["an Edwards curve", jwk(ED.publicKey)],
    ["the other one, which has to say so", jwk(ED448.publicKey, { alg: "EdDSA" })],
    ["a secret", OCT],
    ["a secret with an algorithm", { ...OCT, alg: "HS512" }],
  ])("signs tokens: %s", (_name, member) => {
    expect(publishedKey(member)?.id).toBe("k");
  });

  it.each([
    ["one for something else", { ...RSA_JWK, use: "enc" }],
    ["one for nothing", { ...RSA_JWK, use: "" }],
    ["one without a name", { ...RSA_JWK, kid: undefined }],
    ["one whose name is a number", { ...RSA_JWK, kid: 1 }],
  ])("is a key and signs nothing: %s", (_name, member) => {
    expect(publishedKey(member)?.id).toBe("");
  });

  it.each([
    ["nothing", null],
    ["a text", "k"],
    ["an empty object", {}],
    ["one of no known type", { ...RSA_JWK, kty: "DH" }],
    ["one of another type than its algorithm", { ...RSA_JWK, alg: "HS256" }],
    ["one of an unknown algorithm", { ...RSA_JWK, alg: "RS1" }],
    ["one whose algorithm is a list", { ...RSA_JWK, alg: ["RS256"] }],
    ["a private RSA key", jwk(RSA.privateKey)],
    ["half of an RSA key", { ...RSA_JWK, n: undefined }],
    ["half of a point", { ...P256, y: undefined }],
    ["a point without leading zeros", { ...P256, x: "AQ" }],
    ["a point of another curve", { ...P256, crv: "P-384" }],
    ["a point without a curve", { ...P256, crv: undefined }],
    ["a point that is no text", { ...P256, x: 5 }],
    ["the other Edwards curve without a word", jwk(ED448.publicKey)],
    ["a key that signs nothing", jwk(generateKeyPairSync("x25519").publicKey, { alg: "EdDSA" })],
    ["another", jwk(generateKeyPairSync("x448").publicKey, { alg: "EdDSA" })],
    ["an empty secret", { ...OCT, k: "" }],
    ["a secret that is a public key", { ...OCT, k: Buffer.from(pem(RSA.publicKey)).toString("base64url") }],
  ])("is none: %s", (_name, member) => {
    expect(publishedKey(member)).toBeUndefined();
  });

  it("is never what an algorithm of another kind takes", () => {
    const [secret, open] = [publishedKey(OCT), publishedKey(RSA_JWK)] as [PublishedKey, PublishedKey];
    expect(signatureHolds("HS256", secret, DATA, createHmac("sha256", "secret").update(DATA).digest())).toBe(true);
    expect(signatureHolds("PS384", open, DATA, sign("sha384", DATA, { key: RSA.privateKey, ...PSS(384) }))).toBe(true);
    expect(() => signatureHolds("RS256", secret, DATA, DATA)).toThrow("Could not parse the provided public key.");
    expect(() => signatureHolds("HS256", open, DATA, DATA)).toThrow(/^The specified key is an asymmetric key/);
    expect(() => signatureHolds("ES256", open, DATA, DATA)).toThrow("Could not parse the provided public key.");
  });
});

describe("a token", () => {
  const b64 = (value: unknown) =>
    Buffer.from(typeof value === "string" ? value : JSON.stringify(value)).toString("base64url");
  const token = (header: object, claims: unknown = {}, pad = false) => {
    const parts = [b64({ alg: "HS256", ...header }), b64(claims)];
    const padded = parts.map((one) => (pad ? one.padEnd(Math.ceil(one.length / 4) * 4, "=") : one));
    const signature = createHmac("sha256", "secret").update(padded.join(".")).digest("base64url");
    return [...padded, pad ? `${signature}=` : signature].join(".");
  };
  const options: JwtDecodeOptions = { key: "secret", algorithms: ["HS256"], now: () => 1000 };
  const codeOf = (text: string, more: Partial<JwtDecodeOptions> = {}) => {
    try {
      decodeJwt(text, { ...options, ...more });
      return undefined;
    } catch (error) {
      return (error as JwtError).code;
    }
  };

  it("may be padded, and then in full", () => {
    const padded = token({}, { a: 1 }, true);
    expect(decodeJwt(padded, options)).toEqual({ a: 1 });
    for (const wrong of [padded.replace("=.", "."), `${padded}=`, `${padded}==`, `${padded}.`]) {
      expect(codeOf(wrong)).toBe("DecodeError");
    }
  });

  it.each([
    [{ kid: "k" }, undefined],
    [{ kid: 7 }, "InvalidTokenError"],
    [{ kid: null }, "InvalidTokenError"],
    [{ crit: [] }, "InvalidTokenError"],
    [{ crit: "b64", b64: true }, "InvalidTokenError"],
    [{ crit: [1] }, "InvalidTokenError"],
    [{ crit: ["exp"], exp: 1 }, "InvalidTokenError"],
    [{ crit: ["b64"] }, "InvalidTokenError"],
    [{ crit: ["b64"], b64: true }, undefined],
    [{ crit: ["b64"], b64: false }, "InvalidTokenError"],
    [{ b64: false }, "InvalidTokenError"],
    [{ alg: ["HS256"] }, "InvalidAlgorithmError"],
  ])("with the header %j", (header, code) => {
    expect(codeOf(token(header))).toBe(code);
  });

  it.each([
    [{ sub: 5 }, "InvalidSubjectError"],
    [{ sub: "a", jti: 5 }, "InvalidJTIError"],
    [{ sub: "a", jti: "b" }, undefined],
    [{ iat: "" }, "InvalidIssuedAtError"],
    [{ iat: "1e2" }, "InvalidIssuedAtError"],
    [{ iat: " 9_9 " }, undefined],
    [{ iat: true }, undefined],
    [{ iat: null }, "InvalidIssuedAtError"],
    [{ iat: [1] }, "InvalidIssuedAtError"],
    ['{"exp":1e999}', "DecodeError"],
    ['{"nbf":-1e999}', "DecodeError"],
    [{ exp: 1000.9 }, "ExpiredSignatureError"],
    [{ exp: 1001 }, undefined],
  ])("with the claims %j", (claims, code) => {
    expect(codeOf(token({}, claims))).toBe(code);
  });

  it.each([[], {}, "", 0, false, null])("for nobody when its audience is %j", (aud) => {
    expect(codeOf(token({}, { aud }), { audience: "us" })).toBe("MissingRequiredClaimError");
    expect(codeOf(token({}, { aud }))).toBeUndefined();
  });
});
