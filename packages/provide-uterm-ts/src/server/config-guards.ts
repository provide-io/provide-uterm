//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The configurations that validate and are still not safe to start.
 *
 * Port of what `provide.uterm.server.app.auth` refuses of a token secret and
 * of `security.mode`. Each returns what an operator is told, or nothing.
 */

import { isLoopbackHost } from "../egress/index.ts";
import { isPublicKeyText } from "../serverauth/public-key.ts";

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

/** As much of `[auth]` as the token secret is judged by. */
export interface TokenSecretSettings {
  jwt_public_key_pem: string | null;
  require_jwt_in_production: boolean;
}

/**
 * What is wrong with the secret that tokens are verified with.
 *
 * A public key is no secret: whoever has read it could sign a token with it as
 * an HS256 secret, which is the only way this server verifies one. The floor
 * for a secret holds where others can reach the server, or where the operator
 * asks for it.
 */
export function tokenSecretComplaint(auth: TokenSecretSettings, host: string): string | undefined {
  const configured = auth.jwt_public_key_pem ?? "";
  if (isPublicKeyText(configured)) {
    return (
      "auth.jwt_public_key_pem holds a public key, which this server would use as an HS256 secret: anybody who " +
      "knows the key could forge a token. It verifies HS256 only; set a shared secret"
    );
  }
  const secret = configured.trim();
  if (secret === "" || (isLoopbackHost(host) && !auth.require_jwt_in_production)) {
    return undefined;
  }
  const lowered = secret.toLowerCase();
  if (PLACEHOLDER_VALUES.has(lowered) || PLACEHOLDER_MARKERS.some((marker) => lowered.includes(marker))) {
    return "auth.jwt_public_key_pem uses a known placeholder value; set a real HS256 shared secret";
  }
  return secret.length < MIN_SECRET_CHARS
    ? `auth.jwt_public_key_pem is an HMAC shared secret shorter than ${MIN_SECRET_CHARS} characters`
    : undefined;
}

/** What is wrong with serving the relaxed headers from `host`, in the reference's words. */
export function devHeadersComplaint(
  security: { mode: string; dev_mode_acknowledged: boolean },
  host: string,
): string | undefined {
  if (security.mode !== "dev" || security.dev_mode_acknowledged || isLoopbackHost(host)) {
    return undefined;
  }
  return (
    `security.mode='dev' on a non-loopback bind ('${host}') strips HSTS/CSP/X-Frame-Options, ` +
    "disabling clickjacking/transport/content-injection protection. Use security.mode='strict', or set " +
    "security.dev_mode_acknowledged=true to intentionally serve the relaxed header set on a routable host."
  );
}
