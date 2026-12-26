//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Asks a service of the operator's who owns a captured login.
 *
 * Port of `provide.uterm.server.pam_owner_hook`. The question and the answer
 * are both signed, and the answer repeats the nonce of the question. Whatever
 * goes wrong, the session keeps having no owner, and the login never waits.
 */

import { createHash, randomBytes } from "node:crypto";
import { parseJson } from "../../control-channel/index.ts";
import { EgressBlockedError } from "../../egress/index.ts";
import type { OutboundAnswer } from "../../egress/send.ts";
import type { PamEvent } from "../../pty/index.ts";
import { verifyWebhookSignature } from "../../serverauth/index.ts";
import { askWebhook, type WebhookEndpoint } from "../webhook-question.ts";

/** How many keys of a login are looked at. */
const MAX_KEYS = 4;

/** The subjects of share viewers begin so: with such a name, one of them would be the owner. */
const SHARE_PREFIX = "share:";

const OWNER = /^[A-Za-z0-9][A-Za-z0-9._:@-]{0,127}$/;
const KEY_LINE = /^publickey ([A-Za-z0-9@.-]{1,64}) ([A-Za-z0-9+/]{1,4096}={0,2})$/;

/** Why there is no answer, in a word that is fit for a log. */
export class HookError extends Error {
  readonly reason: string;

  constructor(reason: string) {
    super(reason);
    this.reason = reason;
  }
}

/** What a service says of a login. What it leaves out stays as it is. */
export interface OwnerAnswer {
  owner?: string;
  visibility?: string;
}

/**
 * The type and the fingerprint of a key, as OpenSSH writes them.
 *
 * @returns Nothing for a line that is not entirely right: half a key is another key.
 */
export function keyIn(line: string): { key_type: string; fingerprint: string } | undefined {
  const [, type, text] = KEY_LINE.exec(line) ?? [];
  if (type === undefined || text === undefined || text.length % 4 !== 0) {
    return undefined;
  }
  const blob = Buffer.from(text, "base64");
  // It says its type itself, after the length of that.
  if (blob.length < 4 || blob.readUInt32BE() !== type.length || blob.toString("latin1", 4, 4 + type.length) !== type) {
    return undefined;
  }
  const digest = createHash("sha256").update(blob).digest("base64").replace(/=$/, "");
  return { key_type: type, fingerprint: `SHA256:${digest}` };
}

/** The text under `name`, or nothing when there is none. */
function textAt(answer: Readonly<Record<string, unknown>>, name: string): string | undefined {
  const value = answer[name] ?? undefined;
  if (value !== undefined && typeof value !== "string") {
    throw new HookError(`${name}_not_string`);
  }
  return value;
}

/**
 * What the body of an answer changes of the session.
 *
 * @throws {HookError} When it is no answer to the question with `nonce`.
 */
export function ownerIn(body: Uint8Array, nonce: string): OwnerAnswer {
  let answer: unknown;
  try {
    answer = parseJson(new TextDecoder("utf-8", { fatal: true }).decode(body));
  } catch {
    throw new HookError("body_unparseable");
  }
  if (typeof answer !== "object" || answer === null || Array.isArray(answer)) {
    throw new HookError("body_not_object");
  }
  const given = answer as Readonly<Record<string, unknown>>;
  if (given.nonce !== nonce) {
    throw new HookError("nonce_mismatch");
  }
  const owner = textAt(given, "owner");
  const visibility = textAt(given, "visibility");
  if (owner?.startsWith(SHARE_PREFIX)) {
    throw new HookError("owner_share_prefix");
  }
  if (owner !== undefined && !OWNER.test(owner)) {
    throw new HookError("owner_pattern");
  }
  if (visibility === "public") {
    // Whose a login is, and not that everybody may watch it.
    throw new HookError("visibility_public");
  }
  if (visibility !== undefined && visibility !== "private" && visibility !== "operator") {
    throw new HookError("visibility_invalid");
  }
  return { ...(owner !== undefined && { owner }), ...(visibility !== undefined && { visibility }) };
}

/** What a request that brought no answer failed of. */
function failureOf(error: unknown): string {
  if (error instanceof EgressBlockedError) {
    return "egress_blocked";
  }
  return (error as Error).message.startsWith("timed out") ? "timeout" : "connection_refused";
}

/**
 * Ask who owns the session of a login.
 *
 * @param adopted Whether the login opened while this server was down.
 * @throws {HookError} When there is no valid answer.
 */
export async function askForOwner(
  endpoint: WebhookEndpoint,
  sessionId: string,
  { username, tty, pid, startTicks, sshAuthInfo = [] }: PamEvent,
  adopted: boolean,
): Promise<OwnerAnswer> {
  const nonce = randomBytes(16).toString("base64url");
  const question = {
    version: 1,
    action: "capture_owner",
    nonce,
    session_id: sessionId,
    login: { username, tty: tty || null, pid, start_ticks: startTicks ?? null },
    ssh_keys: sshAuthInfo.slice(0, MAX_KEYS).flatMap((line) => keyIn(line) ?? []),
    adopted,
  };
  let answer: OutboundAnswer;
  try {
    answer = await askWebhook(endpoint, question, { headers: { "X-Uterm-Nonce": nonce } });
  } catch (error) {
    throw new HookError(failureOf(error));
  }
  const { status, body, headers } = answer;
  if (status !== 200) {
    throw new HookError(`status_${status}`);
  }
  const [signature, timestamp] = ["x-uterm-signature", "x-uterm-timestamp"].map((name) => headers[name]?.toString());
  if (!verifyWebhookSignature(endpoint.secret, body, signature, timestamp, { now: endpoint.now() })) {
    throw new HookError("signature_invalid");
  }
  return ownerIn(body, nonce);
}
