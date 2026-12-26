//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The captured sessions that have ended: reading them, and saying whose they are.
 *
 * Port of `provide.uterm.server.routes.previous_sessions`. A session that ended
 * is history, and is read by fewer people than it was: its owner, an admin, and
 * an operator if it was not private. A link never opens one.
 *
 * PAM makes a session without an owner, and whoever runs the login sets one
 * afterwards. Of a login that ends before that only an admin can read what it
 * left, so an admin may still set its owner. Everybody is answered 401, 404 or
 * 403 before what the request says is judged.
 */

import { type CaptureRecord, NotSavedError, type PreviousChanges } from "../capturestate/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { validateSection } from "../serverconfig/index.ts";
import { auditEvent } from "./audit-event.ts";
import type { Authorization } from "./authorization-service.ts";
import {
  type AppServices,
  type FeatureRoute,
  malformedId,
  type RouteCall,
  refusal,
  type ServerFeature,
} from "./feature.ts";
import { readableJson } from "./request-body.ts";
import { INSUFFICIENT_PRIVILEGES } from "./session-access.ts";

const LIST_PATH = "/api/previous-sessions";
const ONE_PATH = "/api/previous-sessions/{session_id}";

const UPDATABLE: ReadonlySet<string> = new Set(["owner", "visibility"]);

/** What a caller is, whatever the session. Asked once for a request, because a policy service is a round trip away. */
interface Standing {
  /** Of the whole server, and may take a session over. */
  admin: boolean;
  /** The one session an admin's grant is for, if it is for one. */
  adminOf: string | undefined;
  operator: boolean;
}

async function standingOf(authorization: Authorization, caller: ServerPrincipal): Promise<Standing> {
  const mayTakeOver = await authorization.hasCapability(caller, "session.control.hijack");
  const scope = caller.roles.has("admin") ? caller.admin_session_scope : null;
  return {
    admin: mayTakeOver && (await authorization.isAdmin(caller)),
    adminOf: mayTakeOver ? (scope ?? undefined) : undefined,
    operator: caller.roles.has("operator"),
  };
}

const isShareViewer = (caller: ServerPrincipal) => caller.subject_id.startsWith("share:");

async function mayRead(
  authorization: Authorization,
  caller: ServerPrincipal,
  standing: Standing,
  { definition }: CaptureRecord,
): Promise<boolean> {
  // That it was public is for those who watched it then: now it is its tenant's.
  if (isShareViewer(caller) || !(await authorization.belongs(caller, definition))) {
    return false;
  }
  if (!(await authorization.canReadSession(caller, definition, { byLink: false }))) {
    return false;
  }
  return (
    (await authorization.isOwner(caller, definition)) ||
    standing.admin ||
    standing.adminOf === definition.session_id ||
    (standing.operator && definition.visibility !== "private")
  );
}

/** What a listing says of one. */
function summaryOf({ definition, endedAt, screen }: CaptureRecord): Record<string, unknown> {
  return {
    id: definition.session_id,
    display_name: definition.display_name,
    owner: definition.owner,
    tenant_id: definition.tenant_id,
    ended_at: endedAt,
    cols: screen?.cols ?? 0,
    rows: screen?.rows ?? 0,
  };
}

async function list(
  { captureState, hub: { authorization } }: AppServices,
  { principal }: RouteCall,
): Promise<Response> {
  const kept = captureState?.previousSessions() ?? [];
  if (kept.length === 0) {
    return Response.json({ sessions: [] });
  }
  const standing = await standingOf(authorization, principal);
  const sessions: Record<string, unknown>[] = [];
  for (const record of kept) {
    if (await mayRead(authorization, principal, standing, record)) {
      sessions.push(summaryOf(record));
    }
  }
  return Response.json({ sessions });
}

const unknown = (sessionId: string) => refusal(404, `unknown previous session: ${sessionId}`);

/** The previous session a request names, as it is listed, or the refusal. */
async function named({ captureState, hub }: AppServices, call: RouteCall): Promise<CaptureRecord | Response> {
  const sessionId = String(call.params.session_id);
  const malformed = malformedId(sessionId);
  if (malformed !== undefined) {
    return malformed;
  }
  const kept = captureState?.previousSummary(sessionId);
  return kept !== undefined && (await hub.authorization.belongs(call.principal, kept.definition))
    ? kept
    : unknown(sessionId);
}

async function get(app: AppServices, call: RouteCall): Promise<Response> {
  const kept = await named(app, call);
  if (kept instanceof Response) {
    return kept;
  }
  const { authorization } = app.hub;
  // Decided before the file with the screen is read.
  if (!(await mayRead(authorization, call.principal, await standingOf(authorization, call.principal), kept))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const { session_id: sessionId } = kept.definition;
  const record = await app.captureState?.previousSession(sessionId);
  if (record === undefined) {
    return unknown(sessionId);
  }
  const shown = [record.screen?.ansi ?? "", ...record.scrollback];
  const [screen, ...scrollback] = await app.hub.textsFor(sessionId, shown, call);
  return Response.json({ ...summaryOf(record), screen, scrollback });
}

/** What a request changes, as the session would take it while it ran, or the refusal. */
async function changesIn(request: Request, { definition }: CaptureRecord): Promise<PreviousChanges | Response> {
  const body = await readableJson(request);
  if (body instanceof Response) {
    return body;
  }
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return refusal(422, "invalid request body");
  }
  const keys = Object.keys(body);
  if (keys.length === 0 || !keys.every((key) => UPDATABLE.has(key))) {
    return refusal(422, "a previous session takes owner and/or visibility, nothing else");
  }
  // One without an owner counts against its PAM user, which is how it began: there is nothing to set back.
  if ("owner" in body && typeof body.owner !== "string") {
    return refusal(422, "owner must be a string");
  }
  const [wrong] = validateSection("SessionDefinition", { ...definition, ...body });
  return wrong === undefined ? (body as PreviousChanges) : refusal(422, wrong.msg);
}

async function update(app: AppServices, call: RouteCall): Promise<Response> {
  const kept = await named(app, call);
  if (kept instanceof Response) {
    return kept;
  }
  const { authorization } = app.hub;
  const { principal } = call;
  const mayChange =
    !isShareViewer(principal) &&
    // One whose scopes keep them from reading it does not become its owner to read it then.
    (await standingOf(authorization, principal)).admin &&
    (await authorization.canMutateSession(principal, kept.definition, "session.control.update"));
  if (!mayChange) {
    return refusal(403, "admin privileges required");
  }
  const changes = await changesIn(call.request, kept);
  if (changes instanceof Response) {
    return changes;
  }
  const { session_id: sessionId } = kept.definition;
  let record: CaptureRecord | undefined;
  try {
    record = await app.captureState?.updatePrevious(sessionId, changes);
  } catch (error) {
    if (error instanceof NotSavedError) {
      return refusal(500, error.message);
    }
    throw error;
  }
  if (record === undefined) {
    return unknown(sessionId);
  }
  auditEvent(app, call, "previous_session.update", kept.definition, changes);
  return Response.json(summaryOf(record));
}

const route = (method: FeatureRoute["method"], template: string, handle: FeatureRoute["handle"]): FeatureRoute => ({
  method,
  template,
  handle,
});

export const PREVIOUS_SESSIONS: ServerFeature = {
  routes: [route("GET", LIST_PATH, list), route("GET", ONE_PATH, get), route("PATCH", ONE_PATH, update)],
};
