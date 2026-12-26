//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * JWT verification for the Worker, and the cache in front of the JWKS
 * endpoint.
 *
 * Port of the verifying half of `provide.uterm.cloudflare.auth.jwt`.
 *
 * The reference has two verification paths — Web Crypto inside the Cloudflare
 * Pyodide runtime, PyJWT everywhere else — because Python has no one
 * implementation that runs in both. `crypto.subtle` is native in Node and in
 * a Worker, so there is one path here, and unlike the reference's (which is
 * marked no-cover and reachable only from integration tests) it is tested
 * directly.
 */

import { parseJson } from "../control-channel/index.ts";
import type { JwtConfig } from "./config.ts";
import {
  adminSessionScope,
  extractRoles,
  findJwk,
  isAdminByAddress,
  issuerOf,
  JwtValidationError,
  type Principal,
  parseJwtParts,
  signInEndOf,
  tenantOf,
  validateClaims,
} from "./jwt.ts";
import { wallNow } from "./workerd.ts";

/** How long a fetched JWKS is served without asking again. */
export const JWKS_CACHE_TTL_S = 60;

/**
 * How long a set is still served when it cannot be refreshed, from its fetch.
 *
 * As long as the server believes one. Without an end a withdrawn key would be
 * good for as long as its issuer is down.
 */
export const JWKS_STALE_MAX_S = 300;

/**
 * How long a failed fetch is remembered before another is attempted.
 *
 * Without it a known-bad endpoint is re-hit on every single request.
 */
export const JWKS_NEGATIVE_TTL_S = 5;

/** How long a fetch may take in all, and how long an answer may be. */
const JWKS_FETCH_TIMEOUT_S = 10;
const JWKS_MAX_BYTES = 1 << 20;

/** The one algorithm this verifier implements. */
const SUPPORTED_ALGORITHM = "RS256";

/** What `crypto.subtle` calls it. */
const WEB_CRYPTO_ALGORITHM = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" } as const;

/** What the cache holds for one endpoint. */
interface CacheEntry {
  fetchedAt: number;
  jwks: unknown;
}

/** How to reach a JWKS endpoint, and what time it is. */
export interface JwksCacheOptions {
  fetch(url: string): Promise<unknown>;
  /** A monotonic clock, in seconds. */
  now?(): number;
  ttlS?: number;
  negativeTtlS?: number;
}

/**
 * A per-isolate JWKS cache with a stale-on-error fallback.
 *
 * A network round-trip on every authenticated request would be expensive
 * enough; a JWKS endpoint that flaps would be worse, because it would take
 * down all authentication while it did. So when a refresh fails and a
 * previously-fetched copy is still held, that copy is served, until it is
 * {@link JWKS_STALE_MAX_S} old.
 *
 * Without such a copy it fails: inventing one would mean accepting tokens
 * signed by anything. Either way no other attempt is made for the negative TTL.
 */
export class JwksCache {
  readonly #fetch: (url: string) => Promise<unknown>;
  readonly #now: () => number;
  readonly #ttlS: number;
  readonly #negativeTtlS: number;
  /** Cached keys, per endpoint — one issuer's must never be served for another's. */
  readonly #entries = new Map<string, CacheEntry>();
  /** Endpoints whose refresh failed, and when another attempt is allowed. */
  readonly #retryAfter = new Map<string, number>();

  constructor(options: JwksCacheOptions) {
    this.#fetch = options.fetch;
    this.#now = options.now ?? (() => Date.now() / 1000);
    this.#ttlS = options.ttlS ?? JWKS_CACHE_TTL_S;
    this.#negativeTtlS = options.negativeTtlS ?? JWKS_NEGATIVE_TTL_S;
  }

  /** The keys for one endpoint, fetched or served from cache. */
  async get(url: string): Promise<unknown> {
    const { fetchedAt = Number.NEGATIVE_INFINITY, jwks }: Partial<CacheEntry> = this.#entries.get(url) ?? {};
    const isYounger = (thanS: number): boolean => this.#now() - fetchedAt < thanS;
    if (isYounger(this.#ttlS)) {
      return jwks;
    }
    if (this.#now() < (this.#retryAfter.get(url) ?? Number.NEGATIVE_INFINITY)) {
      if (isYounger(JWKS_STALE_MAX_S)) {
        return jwks;
      }
      throw new JwtValidationError("the signing keys could not be fetched a moment ago");
    }

    let fetched: unknown;
    try {
      fetched = await this.#fetch(url);
    } catch (error) {
      // From now, not from before: a fetch that hung has taken its time.
      this.#retryAfter.set(url, this.#now() + this.#negativeTtlS);
      if (isYounger(JWKS_STALE_MAX_S)) {
        return jwks;
      }
      throw error;
    }

    this.#entries.set(url, { fetchedAt: this.#now(), jwks: fetched });
    return fetched;
  }
}

/**
 * Verify a token's signature against a JWKS, then validate its claims.
 *
 * A correctly signed token is not thereby a usable one, so both happen here
 * and in that order — there is no point checking the claims of something
 * nobody signed.
 */
export async function verifyRs256(
  token: string,
  jwks: unknown,
  config: JwtConfig,
  now?: number,
): Promise<Record<string, unknown>> {
  const { header, payload, signature, signingInput } = parseJwtParts(token);
  // A header that is `null` or a list parses without complaint — nothing
  // upstream refuses it — and reads as having no fields at all, which the
  // algorithm check below then rejects.
  // The empty fallback cannot change an answer — reading `.alg` off a string
  // or an array yields undefined either way, and the check below refuses it.
  // It is here so the narrowing is stated rather than relied upon.
  const fields = (typeof header === "object" && header !== null ? header : {}) as Record<string, unknown>;
  const alg = fields.alg;

  // The deployment's list first: `none` is the classic forgery — a token
  // asking not to be checked — and it is refused here rather than reaching
  // the verifier.
  // The list holds only strings, so whatever is none is refused with the rest.
  if (!config.algorithms.includes(alg as string)) {
    throw new JwtValidationError(`unsupported algorithm: ${String(alg)}`);
  }
  // Then what this verifier actually implements. A deployment configuring
  // ES256 has to be told, not handed an RS256 check against an EC key.
  if (alg !== SUPPORTED_ALGORITHM) {
    throw new JwtValidationError(`Web Crypto path only supports RS256, got ${String(alg)}`);
  }

  // Reachable only once the algorithm check has passed, so the header is
  // known to carry fields by here.
  const kid = fields.kid;
  const jwk = findJwk(jwks, typeof kid === "string" ? kid : undefined, SUPPORTED_ALGORITHM);

  let key: Awaited<ReturnType<typeof crypto.subtle.importKey>>;
  try {
    // Cast rather than typed: the JWK shape lives in the DOM library, which
    // this package does not take, and a Worker has no DOM either.
    key = await crypto.subtle.importKey("jwk", jwk as never, WEB_CRYPTO_ALGORITHM, false, ["verify"]);
  } catch (error) {
    // A malformed JWK is a refusal, not an exception escaping into the
    // request path.
    throw new JwtValidationError(`unusable key in JWKS: ${(error as Error).message}`);
  }

  // Re-wrapped rather than passed straight through: with the DOM types in
  // scope, `BufferSource` wants an `ArrayBuffer`-backed view, and these are
  // typed over the wider `ArrayBufferLike`. Same bytes either way.
  const valid = await crypto.subtle.verify(
    WEB_CRYPTO_ALGORITHM.name,
    key,
    new Uint8Array(signature),
    new Uint8Array(signingInput),
  );
  if (!valid) {
    throw new JwtValidationError("signature verification failed");
  }

  validateClaims(payload, config, now);
  return payload as Record<string, unknown>;
}

/** The text of an answer, read no further than it may be long. */
async function readAnswer(response: Response): Promise<string> {
  const chunks: Uint8Array[] = [];
  let size = 0;
  for await (const chunk of response.body ?? []) {
    size += chunk.length;
    if (size > JWKS_MAX_BYTES) {
      throw new JwtValidationError("JWKS fetch failed: the answer is too long");
    }
    chunks.push(chunk);
  }
  return new TextDecoder().decode(Buffer.concat(chunks));
}

/**
 * Fetch a JWKS document over HTTP.
 *
 * The scheme is checked before the request is made. The URL comes from
 * deployment configuration and should always be http(s); refusing anything
 * else turns an assumption into a preflight check, and keeps a misconfigured
 * `file:` URL from being opened.
 *
 * Whoever answers here decides whose tokens are good, so only the configured
 * endpoint does: a redirect is a failure, as is every status but 200. What it
 * may take of the isolate's time and memory is limited.
 */
export async function requestJwks(url: string): Promise<unknown> {
  if (!url.startsWith("http://") && !url.startsWith("https://")) {
    throw new JwtValidationError("JWKS URL must be http(s)");
  }
  try {
    const response = await fetch(url, {
      // Not "error", which a Worker does not know.
      redirect: "manual",
      signal: AbortSignal.timeout(JWKS_FETCH_TIMEOUT_S * 1000),
    });
    if (response.status !== 200) {
      throw new JwtValidationError(`JWKS fetch failed: ${response.status}`);
    }
    const answer: unknown = parseJson(await readAnswer(response));
    // A key set is an object; anything else must not replace the one held.
    if (typeof answer !== "object" || answer === null || Array.isArray(answer)) {
      throw new JwtValidationError("JWKS fetch failed: the answer is no key set");
    }
    return answer;
  } catch (error) {
    if (error instanceof JwtValidationError) {
      throw error;
    }
    // Only its kind: what fetch says may quote the URL.
    throw new JwtValidationError(`JWKS fetch failed: ${(error as Error).name}`);
  }
}

/**
 * The cache the Worker uses, one per isolate.
 *
 * The reference keeps this in module globals for the same reason: it is a
 * per-isolate cache, and its TTL only means anything within one long-lived
 * isolate.
 */
export const defaultJwksCache = new JwksCache({ fetch: requestJwks });

/** How to verify, for a caller supplying its own keys or clock. */
export interface DecodeJwtDeps {
  verify?(token: string, config: JwtConfig): Promise<unknown>;
  /** The keys, if not the default per-isolate cache. */
  jwks?: Pick<JwksCache, "get">;
  now?: number;
}

/** Read a claim off a verified payload. */
function claim(claims: unknown, name: string): unknown {
  return typeof claims === "object" && claims !== null ? (claims as Record<string, unknown>)[name] : undefined;
}

/**
 * Verify a token and derive the principal it names.
 *
 * There is no dev bypass: the Worker is always internet-facing, so without a
 * key configured nothing can be verified and nothing is.
 */
export async function decodeJwt(token: string, config: JwtConfig, deps: DecodeJwtDeps = {}): Promise<Principal> {
  if (!config.public_key_pem && !config.jwks_url) {
    throw new JwtValidationError("missing jwt public key");
  }

  // The default fetches the advertised keys and checks the signature. A
  // caller that already holds the keys, or that is testing, supplies its own.
  const verify =
    deps.verify ??
    (async (candidate: string, active: JwtConfig) => {
      if (!active.jwks_url) {
        // A static PEM is the reference's other path; this verifier reads a
        // JWKS, so say which is missing rather than failing on the fetch.
        throw new JwtValidationError("jwt_jwks_url must be configured to verify with Web Crypto");
      }
      const jwks = await (deps.jwks ?? defaultJwksCache).get(active.jwks_url);
      return verifyRs256(candidate, jwks, active, deps.now);
    });

  let claims: unknown;
  try {
    claims = await verify(token, config);
  } catch (error) {
    // A validation error already says why the token was refused; wrapping it
    // would bury that. Anything else is reported as a refusal too, because
    // as far as the request is concerned an unusable key is simply not
    // authenticated.
    if (error instanceof JwtValidationError) {
      throw error;
    }
    throw new JwtValidationError(`failed to verify token: ${(error as Error).message}`);
  }

  const signedInUntil = signInEndOf(claims, config);
  if ((deps.now ?? wallNow()) >= (signedInUntil ?? Number.POSITIVE_INFINITY)) {
    throw new JwtValidationError("token has expired");
  }

  const commonName = String(claim(claims, "common_name") ?? "");
  // A Cloudflare Access service token carries a common name and no human
  // identity. An `email` claim means a user token, which can never be
  // elevated as a service token however the rest of it reads.
  const isServiceToken = commonName !== "" && !claim(claims, "email");

  const subject = String(claim(claims, "sub") ?? "") || commonName;
  if (subject === "") {
    // An unnamed principal cannot be audited, so there is nothing to grant.
    throw new JwtValidationError("missing sub");
  }

  // Admin only where the deployment opted in: a bare common name is too weak
  // a signal to grant it automatically.
  const roles =
    isServiceToken && config.jwt_service_token_admin
      ? ["admin"]
      : [...extractRoles(claims, config), ...(isAdminByAddress(claims, config) ? ["admin"] : [])];
  const who = { subjectId: subject, tenantId: tenantOf(claims, config), issuer: issuerOf(claims), signedInUntil };
  const scope = adminSessionScope(claims, config);
  if (scope === undefined || !roles.includes("admin")) {
    return { ...who, roles };
  }
  return { ...who, roles: roles.filter((role) => role !== "admin"), adminOf: scope };
}
