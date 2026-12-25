//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The configurations that validate and are still not safe to start.
 *
 * Port of what `provide.uterm.server.app.auth` refuses of the auth modes this
 * server has, and of `security.mode`. Each returns what an operator is told, or nothing.
 */

import { pyRepr, pyStrip } from "../pycompat/index.ts";
import { HMAC_ALGORITHMS, isPublicKeyText } from "../serverauth/public-key.ts";

/** Secrets somebody meant to replace. */
const PLACEHOLDER_VALUES: ReadonlySet<string> = new Set([
  "key",
  "token",
  "secret",
  "secret123",
  "dummy-token",
  "dummy-secret",
  "worker-token",
  "worker-secret",
  "jwt-secret",
  "jwt-secret-key",
]);

/** What marks one wherever it stands. */
const PLACEHOLDER_MARKERS = ["change-me", "changeme", "placeholder", "replace-me", "replace_with", "replace-with"];

/** The shortest secret taken: 32 characters are 128 bits in any common encoding. */
const MIN_SECRET_CHARS = 32;

/** The hosts nobody else can reach. An exact list: any other name for them counts as routable. */
const LOOPBACK_HOSTS: ReadonlySet<string> = new Set(["127.0.0.1", "localhost", "::1"]);

/** As much of `[auth]` as decides whether a server may start. */
export interface GuardedAuthSettings {
  mode: string;
  worker_bearer_token: string | null;
  jwt_public_key_pem: string | null;
  jwt_algorithms: readonly string[];
  jwt_jwks_url: string | null;
  require_jwt_in_production: boolean;
}

/** Whether a secret is one somebody meant to replace. */
function isPlaceholder(secret: string): boolean {
  const lowered = pyStrip(secret).toLowerCase();
  return PLACEHOLDER_VALUES.has(lowered) || PLACEHOLDER_MARKERS.some((marker) => lowered.includes(marker));
}

/** Whether a secret is under the floor, in characters as Python counts them. */
const isShort = (secret: string): boolean => [...secret].length < MIN_SECRET_CHARS;

/** Every way of authenticating a caller that there is. Which of them are served is the settings table's. */
const AUTH_MODES = ["dev_token", "jwt", "header", "api_key", "webhook"];

/** What is wrong with serving `mode` from `host`, in the reference's words. */
export function authModeComplaint(mode: string, host: string): string | undefined {
  if (mode === "dev" || mode === "none") {
    return (
      "AUTH_MODE=dev and 'none' have been removed for security reasons. " +
      "Use 'dev_token' for local development or 'jwt' for production."
    );
  }
  if (mode === "dev_token" && !LOOPBACK_HOSTS.has(host)) {
    return (
      "auth.mode='dev_token' is only permitted when server.host is a loopback address " +
      `(127.0.0.1, localhost, or ::1). Got: ${host}`
    );
  }
  if (!AUTH_MODES.includes(mode)) {
    return `auth.mode must be one of ${AUTH_MODES.map(pyRepr).join(", ")}; got: ${pyRepr(mode)}`;
  }
  return undefined;
}

/**
 * What is wrong with the secrets of `jwt` mode, in the reference's words.
 *
 * The floor for a secret holds where others can reach the server, or where the
 * operator asks for it. The worker token is held to it too, though no worker
 * can connect here: a configuration this server starts with is one that every
 * other server starts with.
 */
export function authSecretsComplaint(auth: GuardedAuthSettings, host: string): string | undefined {
  const workerToken = auth.worker_bearer_token ?? "";
  if (pyStrip(workerToken) === "") {
    return `auth.worker_bearer_token is required when auth.mode='${auth.mode}'`;
  }
  const key = auth.jwt_public_key_pem ?? "";
  const blankKey = pyStrip(key) === "";
  const algorithms = auth.jwt_algorithms.map((name) => pyStrip(name).toUpperCase());
  if (auth.require_jwt_in_production || !LOOPBACK_HOSTS.has(host)) {
    if (isPlaceholder(workerToken)) {
      return (
        `auth.worker_bearer_token uses a known placeholder value when auth.mode='${auth.mode}'. ` +
        "Set a high-entropy runtime token."
      );
    }
    if (isShort(workerToken)) {
      return (
        `auth.worker_bearer_token is shorter than ${MIN_SECRET_CHARS} characters when auth.mode='${auth.mode}' on a ` +
        "non-loopback host. Use at least 32 chars of high-entropy material (e.g. `python -c 'import secrets; " +
        "print(secrets.token_urlsafe(32))'`)."
      );
    }
    if (isPlaceholder(key)) {
      return (
        "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. " +
        "Set a real JWT public key or HS256 shared secret."
      );
    }
    const isSecret = !blankKey && !pyStrip(key).startsWith("-----BEGIN");
    if (isSecret && isShort(pyStrip(key)) && algorithms.some((name) => name.startsWith("HS"))) {
      return (
        `auth.jwt_public_key_pem is an HMAC shared secret shorter than ${MIN_SECRET_CHARS} characters. RFC 8725 ` +
        "§3.5 requires HS256 keys ≥256 bits — use a longer secret or switch to an asymmetric " +
        "algorithm (RS256/ES256)."
      );
    }
  }
  if (algorithms.length === 0) {
    return "auth.jwt_algorithms must not be empty when auth.mode='jwt'";
  }
  if (algorithms.includes("NONE")) {
    return "'none' is not permitted in auth.jwt_algorithms";
  }
  if (blankKey && !auth.jwt_jwks_url) {
    return "configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'";
  }
  // Whoever has read a public key could sign a token with it as an HMAC secret.
  const asymmetric = algorithms.some((name) => !HMAC_ALGORITHMS.has(name)) || isPublicKeyText(key);
  if (algorithms.some((name) => HMAC_ALGORITHMS.has(name)) && (asymmetric || auth.jwt_jwks_url)) {
    return (
      "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric " +
      "algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting " +
      "both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms."
    );
  }
  return undefined;
}

/** What is wrong with serving the relaxed headers from `host`, in the reference's words. */
export function devHeadersComplaint(
  security: { mode: string; dev_mode_acknowledged: boolean },
  host: string,
): string | undefined {
  if (security.mode !== "dev" || security.dev_mode_acknowledged || LOOPBACK_HOSTS.has(host)) {
    return undefined;
  }
  return (
    `security.mode='dev' on a non-loopback bind (${pyRepr(host)}) strips HSTS/CSP/X-Frame-Options, ` +
    "disabling clickjacking/transport/content-injection protection. Use security.mode='strict', or set " +
    "security.dev_mode_acknowledged=true to intentionally serve the relaxed header set on a routable host."
  );
}
