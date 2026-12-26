//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The route that takes share viewers' access back:
 * `POST /api/sessions/{session_id}/viewers/revoke`.
 *
 * This runtime's own like the lease routes, not part of the shared contract:
 * the Worker has no share-viewer grant to revoke.
 */

import { identityOf } from "../auth/tenancy.ts";
import { parseJson } from "../control-channel/index.ts";
import { auditEvent } from "./audit-event.ts";
import { type AppServices, malformedId, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import { jsonText } from "./request-body.ts";
import { changeableSession } from "./session-access.ts";
import {
  isShareSubjectOf,
  SHARE_VIEWER_REVOKE_BODY_MAX_BYTES,
  ShareViewerSubjectRevocationsFullError,
} from "./viewer-revocation.ts";
import { LINK_ENDED } from "./withdrawal.ts";

/** A surrogate that is not half of a pair. */
const LONE_SURROGATE = /\p{Cs}/u;

/** JSON's own whitespace (RFC 8259), the only blank a revoke body may be. */
const JSON_WHITESPACE = Buffer.from(" \t\r\n");

/**
 * The share subject a revoke body names, `undefined` to revoke every share
 * viewer, or the refusal to answer with.
 *
 * No body, a blank one, `null` and `{}` all mean the whole session, as before
 * the body existed (`null` is "no body" across the ports, as in the reference's
 * optional bodies). Anything else must be exactly `{"subject": "<string>"}`:
 * an unknown key (a misspelt `subject`) or a `null` subject is refused rather
 * than read as "every viewer", which would close sockets the caller meant to
 * leave open. A byte-order mark is refused, as in the other ports, and so is a
 * body that is not called JSON or is no UTF-8, as everywhere.
 */
async function requestedSubject(request: Request, sessionId: string): Promise<string | undefined | Response> {
  const invalid = (): Response => refusal(422, "invalid request body");
  const raw = await cappedBody(request);
  if (raw === undefined) {
    return invalid();
  }
  if (raw.every((byte) => JSON_WHITESPACE.includes(byte))) {
    return undefined;
  }
  const sent = jsonText(request.headers, raw);
  if (sent instanceof Response) {
    return sent.status === 422 ? invalid() : sent;
  }
  let body: unknown;
  try {
    body = parseJson(sent);
  } catch {
    return invalid();
  }
  if (body === null) {
    return undefined;
  }
  if (typeof body !== "object" || Array.isArray(body)) {
    return invalid();
  }
  const keys = Object.keys(body);
  if (keys.some((key) => key !== "subject")) {
    return invalid();
  }
  if (keys.length === 0) {
    return undefined;
  }
  const subject: unknown = (body as { subject: unknown }).subject;
  // JSON can spell a lone surrogate, which is not text: in a `u` pattern a
  // surrogate code point only matches when it is not half of a pair.
  if (typeof subject !== "string" || LONE_SURROGATE.test(subject)) {
    return invalid();
  }
  return isShareSubjectOf(subject, sessionId)
    ? subject
    : refusal(422, "subject must be a share subject of this session");
}

/**
 * A request's body, or `undefined` once it runs past
 * {@link SHARE_VIEWER_REVOKE_BODY_MAX_BYTES}: reading stops at the chunk that
 * crosses the cap and the rest is never read, since the largest body worth
 * reading is a 512-byte subject in its envelope.
 */
async function cappedBody(request: Request): Promise<Uint8Array | undefined> {
  if (request.body === null) {
    return new Uint8Array();
  }
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (let chunk = await reader.read(); !chunk.done; chunk = await reader.read()) {
    size += chunk.value.length;
    if (size > SHARE_VIEWER_REVOKE_BODY_MAX_BYTES) {
      await reader.cancel();
      return undefined;
    }
    chunks.push(chunk.value);
  }
  const whole = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    whole.set(chunk, offset);
    offset += chunk.length;
  }
  return whole;
}

/** A revoke's answer: the cutoff, the close its `closed` sockets got, and any subject applied. */
function revokedResponse(sessionId: string, revokedAt: number, closed: number, applied: object): Response {
  return Response.json({
    session_id: sessionId,
    revoked_at: revokedAt,
    closed,
    close_code: LINK_ENDED.code,
    close_reason: LINK_ENDED.reason,
    // The subject that was applied, so a caller can see its body was honoured.
    ...applied,
  });
}

/**
 * Revoke a session's share viewers, or one share subject of it when the
 * body names one: record the cutoff and report it.
 *
 * The same gate as everything else here — grammar, existence, privilege —
 * and the privilege is `session.control.update`, so
 * the owner, a session-scoped admin or a global admin. The body is judged
 * after the gate, so a refused caller's body is never read.
 */
async function revokeViewers(app: AppServices, call: RouteCall): Promise<Response> {
  const { request, principal } = call;
  const malformed = malformedId(call.params.session_id);
  if (malformed !== undefined) {
    return malformed;
  }
  const session = await changeableSession(app, call, "session.control.update");
  if (session instanceof Response) {
    return session;
  }
  const { session_id: sessionId } = session;
  const { revocations } = app;
  const subject = await requestedSubject(request, sessionId);
  if (subject instanceof Response) {
    return subject;
  }
  const now = app.clock();
  let revokedAt: number;
  if (subject !== undefined) {
    try {
      revokedAt = revocations.revokeSubject(sessionId, subject, now);
    } catch (error) {
      // The two things revokeSubject throws: this session's cap, or the
      // whole subject table's (ShareViewerRevocationsFullError).
      return error instanceof ShareViewerSubjectRevocationsFullError
        ? refusal(429, "too many viewers of this session revoked one by one; revoke them all instead")
        : refusal(429, "too many viewers revoked one by one; try again later");
    }
    return revoked(app, call, revokedAt, subject);
  }
  // The embedder's service token is a global admin and revokes for
  // everyone, so only other callers are held to a per-principal share. An admin
  // of a tenant is one of them: the table is the whole server's.
  const everyones = principal.tenant_id === null && (await app.hub.authorization.isAdmin(principal));
  const revoker = everyones ? undefined : identityOf(principal);
  try {
    revokedAt = revocations.revoke(sessionId, now, revoker, (evicted) => {
      // The cap made room by dropping this principal's oldest cutoff, so
      // that session's earlier share tokens are admitted again: say so.
      auditEvent(app, call, "session.viewers.cutoff_evicted", evicted, { revoked_session_id: sessionId });
    });
  } catch {
    // The one thing revoke throws: ShareViewerRevocationsFullError.
    return refusal(429, "too many sessions with revoked viewers; try again later");
  }
  return revoked(app, call, revokedAt);
}

/** The cutoff holds from now on: act on it, write it down and say so. */
function revoked(app: AppServices, call: RouteCall, revokedAt: number, subject?: string): Response {
  const sessionId = call.params.session_id as string;
  const closed = visitsOf(app).viewersRevoked(sessionId);
  // Absent for a whole-session revoke, whose answer keeps its original shape.
  const applied = subject === undefined ? {} : { subject };
  auditEvent(app, call, "session.viewers.revoke", sessionId, { closed, revoked_at: revokedAt, ...applied });
  return revokedResponse(sessionId, revokedAt, closed, applied);
}

export const VIEWERS: ServerFeature = {
  routes: [{ method: "POST", template: "/api/sessions/{session_id}/viewers/revoke", handle: revokeViewers }],
};
