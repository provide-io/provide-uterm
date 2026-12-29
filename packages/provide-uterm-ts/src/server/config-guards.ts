//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The configurations that validate and are still not safe to start.
 *
 * Port of what `provide.uterm.server.app.auth` refuses of `[auth]`, of
 * `security.mode`, and of `environment`. Each returns what an operator is told, or
 * nothing.
 */

import { databasePath } from "../controlplane/index.ts";
import { pyRepr, pyStrip } from "../pycompat/index.ts";
import { HMAC_ALGORITHMS, isPublicKeyText } from "../serverauth/public-key.ts";
import { isSafeOrigin, passAudience } from "../sshlogin/index.ts";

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
  header_mode_acknowledged: boolean;
  trusted_proxy_ips: readonly string[];
  identity_provider: string;
  webhook_idp_url: string | null;
  webhook_idp_secret: string | null;
  webhook_idp_require_signed_response: boolean;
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

/** Every way of authenticating a caller that there is. */
const AUTH_MODES = ["dev_token", "jwt", "header", "api_key", "webhook"];

/** What is wrong with the way `host` is to tell its callers apart, in the reference's words. */
export function authModeComplaint(auth: GuardedAuthSettings, host: string): string | undefined {
  const { mode } = auth;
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
  return mode === "header" ? headerModeComplaint(auth, host) : undefined;
}

/** What is wrong with believing the identity headers of whoever reaches `host`. */
function headerModeComplaint(auth: GuardedAuthSettings, host: string): string | undefined {
  if (!auth.header_mode_acknowledged) {
    return (
      "auth.mode='header' requires auth.header_mode_acknowledged=true. " +
      "This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy."
    );
  }
  if (!LOOPBACK_HOSTS.has(host) && auth.trusted_proxy_ips.length === 0) {
    return (
      `auth.mode='header' on a non-loopback bind (${pyRepr(host)}) requires ` +
      "auth.trusted_proxy_ips to be set to the source IP(s) of the trusted " +
      "reverse proxy/load balancer.  Without an IP allowlist, any caller " +
      "that can reach the listener can claim any role via X-Uterm-Role."
    );
  }
  return undefined;
}

/**
 * What is wrong with the secrets of `[auth]`, in the reference's words.
 *
 * The floor for a secret holds where others can reach the server, or where the
 * operator asks for it.
 */
export function authSecretsComplaint(auth: GuardedAuthSettings, host: string): string | undefined {
  const isJwt = auth.mode === "jwt";
  const asksWebhook = auth.identity_provider === "webhook";
  if (asksWebhook && !auth.webhook_idp_url) {
    return "auth.webhook_idp_url is required when auth.identity_provider='webhook'";
  }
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
    if (isJwt && isPlaceholder(key)) {
      return (
        "auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. " +
        "Set a real JWT public key or HS256 shared secret."
      );
    }
    const isSecret = isJwt && !blankKey && !pyStrip(key).startsWith("-----BEGIN");
    if (isSecret && isShort(pyStrip(key)) && algorithms.some((name) => name.startsWith("HS"))) {
      return (
        `auth.jwt_public_key_pem is an HMAC shared secret shorter than ${MIN_SECRET_CHARS} characters. RFC 8725 ` +
        "§3.5 requires HS256 keys ≥256 bits — use a longer secret or switch to an asymmetric " +
        "algorithm (RS256/ES256)."
      );
    }
    const idpSecret = (asksWebhook && auth.webhook_idp_secret) || "";
    if (isPlaceholder(idpSecret)) {
      return "auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret.";
    }
    if (idpSecret !== "" && isShort(idpSecret)) {
      return (
        `auth.webhook_idp_secret is shorter than ${MIN_SECRET_CHARS} characters when ` +
        "auth.identity_provider='webhook' on a non-loopback host. Use at least 32 chars of " +
        "high-entropy material (e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`)."
      );
    }
  }
  return isJwt ? tokenKeyComplaint(auth, algorithms) : undefined;
}

/** What is wrong with the key and the algorithms tokens are verified with. */
function tokenKeyComplaint(auth: GuardedAuthSettings, algorithms: readonly string[]): string | undefined {
  const key = auth.jwt_public_key_pem ?? "";
  if (algorithms.length === 0) {
    return "auth.jwt_algorithms must not be empty when auth.mode='jwt'";
  }
  if (algorithms.includes("NONE")) {
    return "'none' is not permitted in auth.jwt_algorithms";
  }
  if (pyStrip(key) === "" && !auth.jwt_jwks_url) {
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

/** What is wrong with believing whatever answers for the identity provider, in the reference's words. */
export function unsignedIdentityComplaint(
  auth: GuardedAuthSettings,
  environment: string,
  host: string,
): string | undefined {
  const isForgeable = auth.identity_provider === "webhook" && !auth.webhook_idp_require_signed_response;
  if (environment !== "production" || LOOPBACK_HOSTS.has(host) || !isForgeable) {
    return undefined;
  }
  return (
    "environment='production' on a non-loopback bind refuses " +
    "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: " +
    "an unsigned IdP response can be forged in transit to mint any principal. Set " +
    "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set " +
    "environment='dev' to intentionally accept the unverified-response behaviour."
  );
}

/** What a gateway's pass is held against. */
export interface GatewayBounds {
  auth: { gateways: readonly unknown[] };
  server: { public_base_url: string };
  control_plane: { backend: string; database_url: string | null };
}

/**
 * What a server lacks to keep what it promises a gateway, in the reference's words.
 *
 * A pass names the server it is for, so the server has to know its own address
 * for certain; and a key that is forgotten at a restart is one that could be
 * registered again by somebody else.
 *
 * @param isWritten Whether the operator wrote the address out, and it is the one that is bound.
 */
export function gatewaysComplaint(
  { auth, server, control_plane: plane }: GatewayBounds,
  host: string,
  isWritten: boolean,
): string | undefined {
  if (auth.gateways.length === 0) {
    return undefined;
  }
  if (!isWritten) {
    return (
      "auth.gateways needs server.public_base_url written out: a gateway's pass names the server " +
      "it is for (--host and --port replace the address by one that is made up)"
    );
  }
  let origin: string;
  try {
    origin = passAudience(server.public_base_url);
  } catch (error) {
    return `auth.gateways: server.public_base_url ${(error as Error).message}`;
  }
  if (!isSafeOrigin(origin)) {
    return "auth.gateways needs server.public_base_url to be https, unless its host is loopback";
  }
  if (LOOPBACK_HOSTS.has(host)) {
    return undefined;
  }
  // The schema has seen to it that a database has a URL.
  return plane.backend === "sqlite" && databasePath(plane.database_url as string) !== ":memory:"
    ? undefined
    : "auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a " +
        "control_plane.database_url on disk: registered keys must survive a restart";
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
