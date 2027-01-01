//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Server configuration validation.
 *
 * Port of the Python module `provide.uterm.server.config_schema`.
 *
 * Configuration is where a deployment's security posture is actually set, and
 * a validator that accepts a bad combination has made that decision for the
 * operator without telling them.
 */

import * as defaults from "../defaults/capture.ts";
import { CAPTURE_SOCKET_MODES } from "../pty/capture.ts";
import { floatRepr, PY_SPACE, pyStrip } from "../pycompat/index.ts";
import { AUTH_DEFAULTS, AUTH_FIELDS } from "./defaults.ts";
import { checkGateways, checkKeyMaxIdleDays, type GatewayConfig } from "./gateways.ts";

/**
 * A float as CPython's `repr` writes it, which is what these messages carry.
 *
 * The value has already been coerced to a float by the time a rule sees it, so
 * a whole one keeps its `.0` and the two values a comparison cannot order have
 * the interpreter's names rather than JavaScript's.
 */
export function pyFloat(value: number): string {
  if (Number.isNaN(value)) {
    return "nan";
  }
  if (value === Number.POSITIVE_INFINITY) {
    return "inf";
  }
  if (value === Number.NEGATIVE_INFINITY) {
    return "-inf";
  }
  return floatRepr(value);
}

/** The shortest screen interval that means anything: the settle period of a recorded screen. */
const MIN_SCREEN_INTERVAL_S = 0.25;

/**
 * Why a `recording.screen_interval_s` is refused, or undefined when it is fine.
 *
 * 0 turns it off; anything else must be finite and at least the settle period.
 * Written `!(value >= floor)` so a NaN falls into the refusal; inf would record
 * one screen and never another.
 */
export function screenIntervalComplaint(value: unknown): string | undefined {
  const interval = value as number;
  if (interval === 0 || (Number.isFinite(interval) && interval >= MIN_SCREEN_INTERVAL_S)) {
    return undefined;
  }
  return (
    "recording.screen_interval_s must be 0 (only screens sent to a viewer) or a finite number of " +
    `seconds >= ${pyFloat(MIN_SCREEN_INTERVAL_S)}, got: ${pyFloat(interval)}`
  );
}

/** Hosts that count as this machine. */
export const LOOPBACK_HOSTS: readonly string[] = ["127.0.0.1", "::1", "localhost"];

const LOOPBACK = new Set(LOOPBACK_HOSTS);

/**
 * Normalise a mount path.
 *
 * A path without a leading slash registers a route nothing matches, and a
 * trailing one makes two spellings of the same mount.
 *
 * The leading run collapses to one slash rather than being kept: the path is a
 * link prefix (`${appPath}/operator/...`), and one that begins `//` is a
 * protocol-relative URL pointing off-site. Browsers read `\` as `/` and drop
 * tab/CR/LF, so those join the run.
 */
export function cleanPath(value: string | undefined, fallback: string): string {
  const text = pyStrip(value === undefined || value === "" ? fallback : value).replace(/^[/\\\t\r\n]+/, "");
  let end = text.length;
  // charAt returns "" before the start, so a root made entirely of separators terminates too.
  while (text.endsWith("/", end) || PY_SPACE.test(text.charAt(end - 1))) {
    end -= 1;
  }
  return `/${text.slice(0, end)}`;
}

/**
 * Refuse a cleartext outbound URL to anywhere but this machine.
 *
 * These channels carry HMAC secrets, auth headers and the JWKS used to
 * validate admin tokens, so cleartext to a routable host is not a warning.
 * Any scheme that is neither `http` nor `https` is refused outright rather
 * than handed to a client that might do something surprising with it.
 *
 * @throws {Error} Naming the field, so an operator knows which line to change.
 */
export function requireSecureUrl(url: string | null | undefined, fieldName: string): void {
  if (!url) {
    return;
  }
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error(`${fieldName} must use http(s)`);
  }
  if (parsed.protocol === "https:") {
    return;
  }
  if (parsed.protocol !== "http:") {
    throw new Error(`${fieldName} must use http(s)`);
  }
  // Brackets come off an IPv6 host; the comparison is against the address.
  // The lower-casing is belt and braces here — WHATWG URL parsing already
  // normalises an ASCII hostname — but the reference lower-cases explicitly
  // and the comparison should not depend on which parser is underneath.
  const host = parsed.hostname.toLowerCase().replace(/^\[|\]$/g, "");
  // `.localhost` resolves to loopback by convention. A host that merely ends
  // in the *word* is somebody else's, and matching it would be an SSRF.
  if (LOOPBACK.has(host) || host.endsWith(".localhost")) {
    return;
  }
  throw new Error(`${fieldName} must use https:// (cleartext http:// is only allowed for loopback hosts)`);
}

/** Whether a configured string is present rather than blank. */
function present(value: unknown): boolean {
  return String(value ?? "").trim() !== "";
}

/**
 * Refuse a field the schema does not define.
 *
 * A typo in a config file is otherwise a setting that silently does nothing —
 * including a security setting the operator believes is on.
 *
 * @throws {Error} When the input carries a field the model does not have.
 */
function rejectUnknownFields(input: Record<string, unknown>, known: ReadonlySet<string>): void {
  for (const key of Object.keys(input)) {
    if (!known.has(key)) {
      throw new Error("Extra inputs are not permitted");
    }
  }
}

/** What an auth section may carry. */
export interface AuthConfigInput {
  [key: string]: unknown;
}

/**
 * Check an auth section.
 *
 * @throws {Error} On an unknown field, an unsatisfiable combination, or a
 *   cleartext outbound URL.
 */
export function validateAuthConfig(input: AuthConfigInput): void {
  rejectUnknownFields(input, AUTH_FIELDS);
  checkKeyMaxIdleDays((input.ssh_key_max_idle_days ?? AUTH_DEFAULTS.sshKeyMaxIdleDays) as number);
  checkGateways((input.gateways ?? []) as GatewayConfig[]);
  requireSecureUrl(input.webhook_idp_url as string | null | undefined, "auth.webhook_idp_url");
  requireSecureUrl(input.jwt_jwks_url as string | null | undefined, "auth.jwt_jwks_url");
  const identityProvider = (input.identity_provider ?? AUTH_DEFAULTS.identityProvider) as string;
  const requireSigned =
    (input.webhook_idp_require_signed_response as boolean | undefined) ?? AUTH_DEFAULTS.webhookIdpRequireSignedResponse;
  // Verifying a response signature without a shared secret can never succeed.
  // Refusing at load time beats failing every request, or silently not
  // verifying at all.
  if (identityProvider === "webhook" && requireSigned && !present(input.webhook_idp_secret)) {
    throw new Error(
      "requiring a signed IdP response needs auth.webhook_idp_secret; set the secret or " +
        "set auth.webhook_idp_require_signed_response=false to disable verification",
    );
  }
}

/**
 * Check an audit section.
 *
 * @throws {Error} When the chain is on with nowhere to write — a
 *   misconfiguration, not a silent no-op, and the chain's whole point is that
 *   it is tamper-evident.
 */
export function validateAuditConfig(input: Record<string, unknown>): void {
  if (input.chain_enabled === true && !present(input.chain_file)) {
    throw new Error("audit.chain_enabled requires audit.chain_file (the append-only WORM log path)");
  }
}

/**
 * Check a recording section.
 *
 * Zero means unlimited, and zero retention means keep indefinitely; a
 * negative is a typo.
 *
 * @throws {Error} On a negative bound.
 */
export function validateRecordingConfig(input: Record<string, unknown>): void {
  const maxBytes = input.max_bytes;
  if (typeof maxBytes === "number" && maxBytes < 0) {
    throw new Error(`recording.max_bytes must be >= 0 (0 = unlimited), got: ${maxBytes}`);
  }
  const retention = input.retention_s;
  if (typeof retention === "number" && retention < 0) {
    throw new Error(`recording.retention_s must be >= 0 (0 = keep indefinitely), got: ${retention}`);
  }
  const screenInterval = input.screen_interval_s;
  if (typeof screenInterval === "number") {
    const complaint = screenIntervalComplaint(screenInterval);
    if (complaint !== undefined) {
      throw new Error(complaint);
    }
  }
  requireSecureUrl(input.webhook_url as string | null | undefined, "recording.webhook_url");
}

/**
 * Check a control-plane section.
 *
 * @throws {Error} On a non-positive reap interval — zero would be a loop with
 *   no delay in it — a negative retention, or a sqlite backend with nowhere
 *   to store.
 */
export function validateControlPlaneConfig(input: Record<string, unknown>): void {
  const interval = input.reap_interval_s;
  if (typeof interval === "number" && interval <= 0) {
    throw new Error(`control_plane.reap_interval_s must be > 0, got: ${interval}`);
  }
  const retention = input.reap_retention_s;
  if (typeof retention === "number" && retention < 0) {
    throw new Error(`control_plane.reap_retention_s must be >= 0 (0 = reap as soon as past expiry), got: ${retention}`);
  }
  if (input.backend === "sqlite" && !present(input.database_url)) {
    throw new Error("control_plane.database_url is required when control_plane.backend='sqlite'");
  }
}

/**
 * Check a PAM section.
 *
 * @throws {Error} On a cleartext relay or owner-hook URL — they carry who
 *   logged in where — on an owner hook with no URL or no secret to sign with,
 *   and on a hook timeout outside 0.1 to 5 seconds.
 */
export function validatePamConfig(input: Record<string, unknown>): void {
  requireSecureUrl(input.relay_url as string | null | undefined, "pam.relay_url");
  requireSecureUrl(input.capture_owner_hook_url as string | null | undefined, "pam.capture_owner_hook_url");
  const owner = input.capture_owner ?? defaults.PAM_CAPTURE_OWNER;
  if (owner === "hook") {
    if (!input.capture_owner_hook_url) {
      throw new Error("pam.capture_owner_hook_url is required when pam.capture_owner is hook");
    }
    // Whatever a blank secret signs, anybody can.
    if (pyStrip((input.capture_owner_hook_secret as string | null | undefined) ?? "") === "") {
      throw new Error("pam.capture_owner_hook_secret is required when pam.capture_owner is hook");
    }
  }
  const timeout = input.capture_owner_hook_timeout_s ?? defaults.PAM_CAPTURE_OWNER_HOOK_TIMEOUT_S;
  // Written as `!(in range)` so a NaN falls into the refusal.
  if (typeof timeout === "number" && !(timeout >= 0.1 && timeout <= 5.0)) {
    throw new Error(`pam.capture_owner_hook_timeout_s must be between 0.1 and 5.0, got: ${pyFloat(timeout)}`);
  }
}

/**
 * The reference's refusal of a `pam.capture_socket_mode` it would not bind
 * with, or nothing for 0o600 and 0o660.
 *
 * Run on the value as written, before the field's own integer coercion, as the
 * reference's before-validator is: that coercion would read `"432"` or `true`
 * as a mode. This port has no capture connector, so nothing binds with the
 * mode; one server.toml is still meant to load on any port, and to be refused
 * by each in the same words. A divergence it cannot close: JavaScript has one
 * number type, so `432.0`, which the reference refuses as a float, reads here
 * as the integer 432.
 */
export function captureSocketModeComplaint(value: unknown): string | undefined {
  // Number.isInteger is false for anything that is not a number, so this one
  // test refuses a string, a bool and a fraction alike. A `typeof` test in
  // front of it would test nothing more, and a mutation run reports a test
  // that cannot change the answer as a survivor no test can kill.
  if (!Number.isInteger(value)) {
    return "pam.capture_socket_mode must be an integer: 0o600 or 0o660";
  }
  // TypeScript does not narrow on Number.isInteger, so the type it has just
  // established is written out here.
  const mode = value as number;
  if (CAPTURE_SOCKET_MODES.includes(mode)) {
    return undefined;
  }
  // As Python's oct() writes it: the sign ahead of the prefix.
  const sign = mode < 0 ? "-" : "";
  return `pam.capture_socket_mode must be 0o600 or 0o660, got: ${sign}0o${Math.abs(mode).toString(8)}`;
}

/**
 * Check a governance section.
 *
 * Five outbound channels, every one of them either carrying a shared secret or
 * being asked whether a session may proceed. A policy or authorisation answer
 * arriving over cleartext is one anybody on the path can rewrite.
 *
 * @throws {Error} On a cleartext URL to anywhere but loopback.
 */
export function validateGovernanceConfig(input: Record<string, unknown>): void {
  const endpoint = input.output_policy_webhook_url as string | null | undefined;
  const secret = input.output_policy_webhook_secret as string | null | undefined;
  const timeout = (input.output_policy_webhook_timeout_s ?? 2) as number;
  if (input.output_policy === "webhook") {
    if (!endpoint?.trim()) throw new Error("governance.output_policy requires output_policy_webhook_url");
    if (secret != null && !secret.trim()) throw new Error("governance.output_policy_webhook_secret must not be blank");
  } else if (endpoint != null || secret != null) {
    throw new Error("governance.output_policy must be webhook to configure its endpoint");
  }
  if (!(timeout > 0 && timeout <= 60)) throw new Error("governance.output_policy_webhook_timeout_s must be in (0, 60]");
  requireSecureUrl(endpoint, "governance.output_policy_webhook_url");
  for (const field of [
    "policy_webhook_url",
    "registry_webhook_url",
    "authz_webhook_url",
    "behavioral_audit_url",
    "telemetry_webhook_url",
  ]) {
    requireSecureUrl(input[field] as string | null | undefined, `governance.${field}`);
  }
}

/**
 * Normalise a filesystem path the way `pathlib.Path` does.
 *
 * Duplicate and trailing separators go, a bare `.` component goes, and `..` is
 * kept — resolving it would need the filesystem and would change what the path
 * means when a symlink is in it.
 */
export function normalizePath(value: string): string {
  const absolute = value.startsWith("/");
  const parts = value.split("/").filter((part) => part !== "" && part !== ".");
  const joined = parts.join("/");
  if (absolute) {
    return `/${joined}`;
  }
  return joined === "" ? "." : joined;
}

/** The most days a previous capture session is kept (`session_persistence.previous_keep_days`). */
export const MAX_PREVIOUS_KEEP_DAYS = defaults.MAX_PREVIOUS_KEEP_DAYS;

/** The most rows of scrollback a previous capture session keeps (`session_persistence.previous_scrollback_lines`). */
export const MAX_PREVIOUS_SCROLLBACK_LINES = defaults.MAX_PREVIOUS_SCROLLBACK_LINES;

/**
 * The reference's refusal of a `previous_keep_days` outside its bounds, or
 * nothing when the value is inside them.
 *
 * This port has no capture connector, so it keeps no capture session; it
 * still loads a config that sets these, and refuses one the reference would.
 * One function a field, so neither message can stand in for the other.
 */
export function keepDaysComplaint(value: number): string | undefined {
  return value < 0 || value > MAX_PREVIOUS_KEEP_DAYS
    ? `session_persistence.previous_keep_days must be between 0 (keep no previous sessions) and ${MAX_PREVIOUS_KEEP_DAYS}, got: ${value}`
    : undefined;
}

/** The reference's refusal of a `previous_scrollback_lines` outside its bounds, or nothing. */
export function scrollbackLinesComplaint(value: number): string | undefined {
  return value < 0 || value > MAX_PREVIOUS_SCROLLBACK_LINES
    ? `session_persistence.previous_scrollback_lines must be between 0 and ${MAX_PREVIOUS_SCROLLBACK_LINES}, got: ${value}`
    : undefined;
}

/** Each bounded `[session_persistence]` field, and its refusal. */
const SESSION_PERSISTENCE_BOUNDS = {
  previous_keep_days: keepDaysComplaint,
  previous_scrollback_lines: scrollbackLinesComplaint,
} as const;

/**
 * The reference's refusal of a `state_dir` that is not absolute, or nothing.
 *
 * Given the path already normalised as the reference's `Path` writes it, so
 * the message quotes the same text; `null` (the default) is not refused here.
 */
export function stateDirComplaint(value: string | null): string | undefined {
  return value === null || value.startsWith("/")
    ? undefined
    : `session_persistence.state_dir must be an absolute path, got: ${value}`;
}

/** The refusal of a section that keeps something with nowhere named to keep it. */
export const STATE_DIR_REQUIRED =
  "session_persistence.state_dir is required when session_persistence.persist_capture " +
  "is on or session_persistence.previous_keep_days is above 0";

/**
 * Check a session-persistence section.
 *
 * @throws {Error} On a number of days or of scrollback rows outside its
 *   bounds, a `state_dir` that is not absolute, or either feature on with no
 *   `state_dir` at all.
 */
export function validateSessionPersistenceConfig(input: Record<string, unknown>): void {
  for (const [field, complaintOf] of Object.entries(SESSION_PERSISTENCE_BOUNDS)) {
    const value = input[field];
    // Only a number is bounded: any other type is its field's complaint.
    const complaint = typeof value === "number" ? complaintOf(value) : undefined;
    if (complaint !== undefined) {
      throw new Error(complaint);
    }
  }
  const stateDir = typeof input.state_dir === "string" ? normalizePath(input.state_dir) : null;
  const absolute = stateDirComplaint(stateDir);
  if (absolute !== undefined) {
    throw new Error(absolute);
  }
  const keeps =
    input.persist_capture === true || (typeof input.previous_keep_days === "number" && input.previous_keep_days > 0);
  if (keeps && stateDir === null) {
    throw new Error(STATE_DIR_REQUIRED);
  }
}
