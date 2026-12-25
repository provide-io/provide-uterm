//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who asks a session for something, and what they may have of it.
 *
 * Port of `may_read_session` in `provide.uterm.cloudflare.do.session_runtime.auth`
 * and `_can_mutate_session` in `provide.uterm.cloudflare.api.http_routes`.
 */

import { type BoundedPattern, compileBounded, type PatternError } from "../patterns/index.ts";
import { pyStr } from "../pycompat/index.ts";
import type { BrowserRole } from "./attachment.ts";
import { readText } from "./body.ts";
import { jsonResponse } from "./http.ts";
import { decodeJwt } from "./jwt-verify.ts";
import type { SessionMeta } from "./registry.ts";
import type { Session } from "./session.ts";
import {
  browserRoleForRequest,
  browserSubjectForRequest,
  type SessionAuthContext,
  shareRoleForRequest,
} from "./session-auth.ts";
import { requestJson } from "./session-io.ts";
import { wallNow } from "./workerd.ts";

/** Somebody who was let in. */
export interface Caller {
  role: BrowserRole;
  /** Who it is, if they signed in. */
  subject: string | undefined;
  /** Whether the role is that of a link to this session, and not their own. */
  guest: boolean;
  /** Whether they signed in as an admin of the deployment, whatever link they hold. */
  admin: boolean;
}

/** What a session's routes have to go by. */
export interface SessionRequest {
  session: Session;
  request: Request;
  url: URL;
  /** The path, decoded. */
  path: string;
  caller: Caller;
}

/** Answers for one thing that can be asked of a session, with what stands in the path. */
export type SessionHandler = (
  asked: SessionRequest & { params: Readonly<Record<string, string>> },
) => Promise<Response>;

/** Who sent a request that was let in. */
export async function callerOf(request: Request, context: SessionAuthContext): Promise<Caller> {
  const now = wallNow();
  const guest = shareRoleForRequest(request, context, now) !== undefined;
  const role = (await browserRoleForRequest(request, context, decodeJwt, now)) as BrowserRole;
  const withoutLinks = { ...context, controlTokenHash: undefined, shareTokenHash: undefined };
  try {
    return {
      guest,
      role,
      subject: await browserSubjectForRequest(request, context, decodeJwt),
      admin: (await browserRoleForRequest(request, withoutLinks, decodeJwt, now)) === "admin",
    };
  } catch (error) {
    if (!guest) {
      throw error;
    }
    // Who it is cannot be told now, so the link is all that counts.
    return { guest, role, subject: undefined, admin: false };
  }
}

/** Whether a session is somebody's own. */
function owns({ subject }: Caller, { owner }: SessionMeta): boolean {
  return subject !== undefined && subject === owner;
}

/** Whether somebody may see what is in a session, over a socket or by asking. */
export function mayRead(caller: Caller, meta: SessionMeta): boolean {
  const { visibility } = meta;
  return (
    visibility === "public" ||
    caller.guest ||
    caller.role === "admin" ||
    (visibility === "operator" && caller.role === "operator") ||
    owns(caller, meta)
  );
}

/**
 * Whether somebody may say what becomes of a session and its output.
 *
 * Its owner may and an admin of the deployment, by who they are. A link counts
 * for nothing here, neither for its holder nor against them: a control link is
 * for typing in the session, not for giving it away.
 */
export function mayChange(caller: Caller, meta: SessionMeta): boolean {
  return caller.admin || owns(caller, meta);
}

/** That something is not done, as the caller is told. */
export class Refusal extends Error {
  readonly status: number;
  readonly more: Readonly<Record<string, unknown>>;

  constructor(status: number, error: string, more: Readonly<Record<string, unknown>> = {}) {
    super(error);
    this.status = status;
    this.more = more;
  }

  /** The answer that says so. */
  get response(): Response {
    return jsonResponse({ error: this.message, ...this.more }, this.status);
  }
}

/** Turn away whoever is no admin. */
export function requireAdmin({ role }: Caller): void {
  if (role !== "admin") {
    throw new Refusal(403, "admin role required");
  }
}

/** Turn away whoever may only look on. */
export function requireChange({ session, caller }: SessionRequest, error = "owner or admin role required"): void {
  if (!mayChange(caller, session.state.meta)) {
    throw new Refusal(403, error);
  }
}

/** The pattern that a caller wants events chosen by. */
export function requireFilter(pattern: string, maxLength: number): BoundedPattern {
  try {
    return compileBounded(pattern, maxLength);
  } catch (error) {
    throw new Refusal(422, `invalid pattern: ${(error as PatternError).message}`);
  }
}

/** A field as text. One that is not there, or says nothing, is empty. */
export function textField(payload: Record<string, unknown>, name: string): string {
  return payload[name] ? pyStr(payload[name]) : "";
}

/** What a body says, which is nothing unless it is a JSON object and sent as one. */
export async function readPayload(request: Request): Promise<Record<string, unknown>> {
  const text = await readText(request);
  if (text === undefined) {
    throw new Refusal(413, "request body too large");
  }
  return requestJson(request.headers.get("Content-Type") ?? undefined, text);
}
