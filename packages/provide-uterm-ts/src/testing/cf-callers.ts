//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A made-up deployment, its identity provider and its callers.
 *
 * On its own, for what runs without vitest.
 */

/** Where the made-up deployment is, and who vouches for its callers. */
export const ORIGIN = "https://uterm.example.test";
export const JWKS_URL = "https://idp.example.test/jwks";
const ISSUER = "https://idp.example.test";
const AUDIENCE = "uterm";
/** Long enough to be let through as a secret, and none. */
export const WORKER_TOKEN = "a-worker-bearer-of-more-than-32-characters"; // pragma: allowlist secret

/** What the deployment is configured with. */
export const ENV = {
  AUTH_MODE: "jwt",
  JWT_JWKS_URL: JWKS_URL,
  JWT_ISSUER: ISSUER,
  JWT_AUDIENCE: AUDIENCE,
  WORKER_BEARER_TOKEN: WORKER_TOKEN,
} as const;

const SIGNING = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" } as const;
type KeyPair = Extract<Awaited<ReturnType<typeof crypto.subtle.generateKey>>, { privateKey: unknown }>;

let keys: Promise<{ pair: KeyPair; jwks: unknown }> | undefined;

async function makeKeys(): Promise<{ pair: KeyPair; jwks: unknown }> {
  const pair = (await crypto.subtle.generateKey(
    { ...SIGNING, modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) },
    true,
    ["sign", "verify"],
  )) as KeyPair;
  const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey);
  return { pair, jwks: { keys: [{ ...jwk, kid: "k1", alg: "RS256", use: "sig" }] } };
}

/** The keys that the identity provider shows. */
export async function publicKeys(): Promise<unknown> {
  keys ??= makeKeys();
  return (await keys).jwks;
}

/** A token of the identity provider for one caller. */
export async function tokenFor(
  subject: string,
  roles: string[],
  claims: Record<string, unknown> = {},
): Promise<string> {
  keys ??= makeKeys();
  const { pair } = await keys;
  const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const now = Math.trunc(Date.now() / 1000);
  const payload = { sub: subject, roles, iss: ISSUER, aud: AUDIENCE, iat: now, exp: now + 86_400, ...claims };
  const signed = `${encode({ alg: "RS256", kid: "k1" })}.${encode(payload)}`;
  const signature = await crypto.subtle.sign(SIGNING.name, pair.privateKey, Buffer.from(signed));
  return `${signed}.${Buffer.from(signature).toString("base64url")}`;
}
