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
import { isThereFor, nameOf, reaches, runsOwn } from "./jwt.ts";
import { decodeJwt } from "./jwt-verify.ts";
import type { Session } from "./session.ts";
import { isLinkGood, roleOf, type SessionAuthContext, sessionOf, type Visitor, visitorOf } from "./session-auth.ts";
import { requestJson } from "./session-io.ts";
import { wallNow } from "./workerd.ts";

/** Somebody who was let in. */
export interface Caller {
  role: BrowserRole;
  /** Who it is among the people of every tenant, if they signed in. */
  name: string | undefined;
  /** Whether the session is their own, and they do more than watch. */
  owner: boolean;
  /** Whether the role is that of a link to this session, and not their own. */
  guest: boolean;
  /** Whether they signed in as an admin of the session, whatever link they hold. */
  admin: boolean;
  /** Whether the session is there for them. If not they are answered as for one that nobody has. */
  there: boolean;
  /**
   * Whether they are there to watch only: a session for everybody, of a tenant
   * that is not theirs. They neither meet the people in it nor learn of them.
   */
  outsider: boolean;
  /** What they came with, to be judged by again. */
  visitor: Visitor;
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

/** What somebody may have of a session as it is now, with what they came with. */
export function rightsOf({ principal, link: shown }: Visitor, context: SessionAuthContext, now: number): Caller {
  const link = shown && isLinkGood(shown, context, now) ? shown : undefined;
  const guest = link !== undefined;
  const session = sessionOf(context);
  return {
    guest,
    role: roleOf({ principal, link }, context),
    name: principal && nameOf(principal),
    owner: principal !== undefined && runsOwn(principal, session),
    outsider: !(guest || (principal !== undefined && reaches(principal, session))),
    there: guest || (principal !== undefined && isThereFor(principal, session)),
    admin: roleOf({ principal }, context) === "admin",
    visitor: { principal, link },
  };
}

/**
 * Who sent a request that was let in.
 *
 * @param context What there is to go by. It is asked for again once it is known
 *   who they are, for it may have changed meanwhile.
 */
export async function callerOf(request: Request, context: () => SessionAuthContext): Promise<Caller> {
  const visitor = await visitorOf(request, context(), decodeJwt, wallNow());
  return rightsOf(visitor, context(), wallNow());
}

/**
 * Whether somebody may see what is in a session, over a socket or by asking.
 *
 * Nobody has a role in it whom it is not shown to, see `roleOf`.
 */
export function mayRead({ guest, role }: Caller, { visibility }: { visibility?: string | undefined }): boolean {
  return visibility === "public" || guest || role !== "viewer";
}

/**
 * Whether somebody may say what becomes of a session and its output.
 *
 * Its owner may and an admin of it, by who they are. A link counts
 * for nothing here, neither for its holder nor against them: a control link is
 * for typing in the session, not for giving it away.
 */
export function mayChange({ admin, owner }: Caller): boolean {
  return admin || owner;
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

/** Turn away whoever neither may change the session nor drives it. The holder of a control link does. */
export function requireDriver(asked: SessionRequest): void {
  if (asked.caller.role !== "admin") {
    requireChange(asked);
  }
}

/** Turn away whoever is there to watch only, and has no part in what was. */
export function requirePart({ outsider }: Caller): void {
  if (outsider) {
    throw new Refusal(403, "forbidden");
  }
}

/** Turn away whoever may only look on. */
export function requireChange({ caller }: SessionRequest, error = "owner or admin role required"): void {
  if (!mayChange(caller)) {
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
