//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes that list, make, change, run and remove sessions.
 *
 * Port of the write half of `provide.uterm.server.routes.sessions`, with the
 * two routes that say what sessions there are. What sessions put out is in
 * `session-output-routes.ts`.
 */

import { SESSION_LIFECYCLES } from "../bridge/index.ts";
import type { InputMode } from "../hub/index.ts";
import { pyStr, pyStrip } from "../pycompat/index.ts";
import { auditEvent } from "./audit-event.ts";
import { type AppServices, type RouteCall, refusal, type ServerFeature, sharedRoute } from "./feature.ts";
import { INPUT_MODES } from "./hijack-routes.ts";
import { finiteNumber, jsonObject } from "./request-body.ts";
import {
  answered,
  changeableSession,
  INSUFFICIENT_PRIVILEGES,
  mayRead,
  readableSession,
  readerOf,
  sessionFor,
  shownTo,
  tenantNamed,
} from "./session-access.ts";
import { filterSessions, type SessionListQuery } from "./session-registry.ts";
import type { SessionDefinition, SessionRuntimeStatus } from "./session-status.ts";

/** What a mode nobody defined is refused with. It names both permitted values. */
export const INPUT_MODE_DETAIL = "input_mode must be 'open' or 'hijack'";

/** How bad what an annotation notes is. */
const SEVERITIES = new Set(["info", "warning", "high", "critical"]);

/** An integer query parameter, or nothing when it is outside its bounds. */
function boundedInteger(raw: string | null, fallback: number, low: number, high: number): number | undefined {
  if (raw === null) {
    return fallback;
  }
  const value = Number(raw);
  return Number.isInteger(value) && value >= low && value <= high ? value : undefined;
}

/**
 * Read the query a session list was asked for.
 *
 * `undefined` means the query itself is invalid, which is a 422 — the
 * reference reaches the same status through its framework's own validation.
 */
export function parseListQuery(parameters: URLSearchParams): SessionListQuery | undefined {
  const q = parameters.get("q");
  if (q !== null && q.length > 200) {
    return undefined;
  }
  const limit = boundedInteger(parameters.get("limit"), 50, 1, 200);
  const offset = boundedInteger(parameters.get("offset"), 0, 0, Number.MAX_SAFE_INTEGER);
  if (limit === undefined || offset === undefined) {
    return undefined;
  }
  return {
    tag: parameters.getAll("tag"),
    connector_type: parameters.get("connector_type") ?? undefined,
    visibility: parameters.get("visibility") ?? undefined,
    state: parameters.get("state") ?? undefined,
    q: q ?? undefined,
    sort: parameters.get("sort") ?? "created_at",
    order: parameters.get("order") ?? "desc",
    limit,
    offset,
  };
}

async function list(app: AppServices, call: RouteCall): Promise<Response> {
  const query = parseListQuery(call.url.searchParams);
  if (query === undefined) {
    return refusal(422, "invalid query parameters");
  }
  // Filtered by what this caller may read before anything is narrowed, so a
  // paged list never spends its page on sessions it then hides.
  const visible: SessionRuntimeStatus[] = [];
  for (const status of app.registry.statuses()) {
    if (await mayRead(app, call.principal, status)) {
      visible.push(shownTo(await readerOf(app, call, status), status));
    }
  }
  return Response.json(filterSessions(visible, query));
}

async function get(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await readableSession(app, call);
  if (session instanceof Response) {
    return session;
  }
  const status = app.registry.status(session.session_id) as SessionRuntimeStatus;
  return Response.json(shownTo(await readerOf(app, call, session), status));
}

async function create(app: AppServices, call: RouteCall): Promise<Response> {
  const { principal, request } = call;
  if (!(await app.hub.authorization.canCreateSession(principal))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  if (!(await app.hub.authorization.canUseConnector(principal, pyStr(body.connector_type ?? null)))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const named = tenantNamed(body);
  if (named !== undefined) {
    return named;
  }
  if (!(await app.hub.authorization.isAdmin(principal))) {
    if ((body.owner ?? principal.subject_id) !== principal.subject_id) {
      return refusal(403, "owner must match authenticated subject");
    }
    body.owner = principal.subject_id;
  }
  return answered(async () => {
    const status = await app.sessions.create({ ...body, tenant_id: principal.tenant_id });
    auditEvent(app, call, "session.create", status.session_id);
    return status;
  });
}

async function update(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await changeableSession(app, call, "session.control.update");
  if (session instanceof Response) {
    return session;
  }
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const named = tenantNamed(body);
  if (named !== undefined) {
    return named;
  }
  const allowOwnerChange = "owner" in body;
  if (allowOwnerChange && !(await app.hub.authorization.isAdmin(call.principal))) {
    return refusal(403, "admin privileges required to reassign owner");
  }
  const { session_id: sessionId, owner: from } = session;
  return answered(async () => {
    try {
      return await app.sessions.update(sessionId, body, { allowOwnerChange });
    } finally {
      // Also when something after it failed: the owner is the new one.
      const to = app.registry.definition(sessionId)?.owner;
      if (allowOwnerChange && to !== undefined && to !== from) {
        auditEvent(app, call, "session.owner_change", sessionId, { from, to });
      }
    }
  });
}

async function remove(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await changeableSession(app, call, "session.control.delete");
  if (session instanceof Response) {
    return session;
  }
  await app.sessions.remove(session.session_id);
  auditEvent(app, call, "session.delete", session);
  return Response.json({ ok: true });
}

/** What there is to choose the sessions of a bulk delete by. */
const BULK_FIELDS: ReadonlySet<string> = new Set(["state", "older_than_s"]);

const STATES: readonly unknown[] = SESSION_LIFECYCLES.toSorted();

/**
 * The filter of a bulk delete, or the refusal when it is not all understood.
 *
 * Passing over a field, or taking a value that says nothing for no value, would
 * delete more than was asked for. An empty filter is every session.
 */
function bulkFilter(body: Readonly<Record<string, unknown>>): Record<string, unknown> | Response {
  const { filter, ...others } = body;
  if (typeof filter !== "object" || filter === null || Array.isArray(filter)) {
    return refusal(422, "filter must be an object");
  }
  if (Object.keys(others).length > 0) {
    return refusal(422, "nothing but filter may be given");
  }
  if (Object.keys(filter).some((field) => !BULK_FIELDS.has(field))) {
    return refusal(422, "sessions can only be filtered by state and older_than_s");
  }
  const chosen = filter as Record<string, unknown>;
  if ("state" in chosen && !STATES.includes(chosen.state)) {
    return refusal(422, `state must be one of ${STATES.join(", ")}`);
  }
  if ("older_than_s" in chosen && chosen.older_than_s === null) {
    return refusal(422, "older_than_s must be a finite number");
  }
  return chosen;
}

/** Remove every session in a state, or stopped for so long, or both. */
async function bulkRemove(app: AppServices, call: RouteCall): Promise<Response> {
  if (!(await app.hub.authorization.isAdmin(call.principal))) {
    return refusal(403, "admin privileges required for bulk delete");
  }
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const filter = bulkFilter(body);
  if (filter instanceof Response) {
    return filter;
  }
  const { state } = filter;
  const olderThanS = finiteNumber(filter, "older_than_s");
  if (olderThanS instanceof Response) {
    return olderThanS;
  }
  const now = app.clock();
  const within: SessionRuntimeStatus[] = [];
  for (const status of app.registry.statuses()) {
    if (await app.hub.authorization.canMutateSession(call.principal, status, "session.control.delete")) {
      within.push(status);
    }
  }
  const chosen = within
    .filter((status) => state === undefined || status.lifecycle_state === state)
    .filter(({ stopped_at }) => olderThanS === undefined || (stopped_at !== null && now - stopped_at >= olderThanS));
  // An entry of the audit is about one tenant.
  for (const tenant of new Set(chosen.map(({ tenant_id }) => tenant_id))) {
    const sessionIds = chosen.filter(({ tenant_id }) => tenant_id === tenant).map(({ session_id }) => session_id);
    for (const sessionId of sessionIds) {
      await app.sessions.remove(sessionId);
    }
    const affected = { session_id: sessionIds.join(","), tenant_id: tenant };
    auditEvent(app, call, "session.bulk_delete", affected, { count: sessionIds.length, filter });
  }
  return Response.json({ deleted: chosen.length });
}

async function setMode(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await sessionFor(app, call, (one) =>
    app.hub.authorization.canDriveSession(call.principal, one, "session.control.mode"),
  );
  if (session instanceof Response) {
    return session;
  }
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const mode = typeof body.input_mode === "string" ? pyStrip(body.input_mode) : "";
  if (!INPUT_MODES.has(mode)) {
    return refusal(422, INPUT_MODE_DETAIL);
  }
  return answered(() => app.sessions.setMode(session.session_id, mode as InputMode));
}

/** A route that does one thing to a session, takes `capability`, and answers with how the session is then. */
function control(name: string, capability: string, act: (app: AppServices, sessionId: string) => unknown) {
  return sharedRoute(name, async (app, call) => {
    const session = await changeableSession(app, call, capability);
    return session instanceof Response ? session : answered(async () => act(app, session.session_id));
  });
}

/** Note something about a session, for its recording and for whoever watches it. */
async function annotate(app: AppServices, call: RouteCall): Promise<Response> {
  const session: SessionDefinition | Response = await changeableSession(app, call, "session.control.update");
  if (session instanceof Response) {
    return session;
  }
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const label = pyStrip(pyStr(body.label === undefined ? "" : body.label));
  if (label === "") {
    return refusal(400, "label is required");
  }
  const severity = pyStr(body.severity === undefined ? "info" : body.severity);
  if (!SEVERITIES.has(severity)) {
    return refusal(400, `invalid severity: ${severity}`);
  }
  const description = pyStr(body.description === undefined ? "" : body.description);
  const annotation = { label, description, severity, source: "agent", principal: call.principal.subject_id };
  await app.sessions.record(session.session_id, "annotation", annotation);
  const event = await app.hub.appendEvent(session.session_id, "annotation", annotation);
  // What the hub kept, which holds no secrets.
  auditEvent(app, call, "session.annotate", session.session_id, event.data as Record<string, unknown>);
  return Response.json({ ts: app.clock(), seq: event.seq });
}

async function analyze(app: AppServices, call: RouteCall): Promise<Response> {
  // Not by a tunnel link, which is for the terminal and nothing beside it. And
  // it gives the session's worker something to do, which is more than watching.
  const { authorization } = app.hub;
  const session = await sessionFor(
    app,
    call,
    async (one) =>
      (await authorization.belongs(call.principal, one)) &&
      authorization.canReadSession(call.principal, one, { byLink: false }),
  );
  if (session instanceof Response) {
    return session;
  }
  const analysis = await app.sessions.analyze(session.session_id);
  return Response.json({ session_id: session.session_id, analysis });
}

export const SESSIONS: ServerFeature = {
  routes: [
    sharedRoute("sessions.list", list),
    sharedRoute("sessions.get", get),
    sharedRoute("sessions.create", create),
    sharedRoute("sessions.update", update),
    sharedRoute("sessions.delete", remove),
    sharedRoute("sessions.bulk_delete", bulkRemove),
    sharedRoute("sessions.set_mode", setMode),
    // Whoever may start a session may stop it, too.
    control("sessions.connect", "session.control.connect", (app, id) => app.sessions.start(id)),
    control("sessions.disconnect", "session.control.connect", (app, id) => app.sessions.stop(id)),
    control("sessions.restart", "session.control.connect", (app, id) => app.sessions.restart(id)),
    control("sessions.clear", "session.control.clear", (app, id) => app.sessions.clear(id)),
    sharedRoute("sessions.annotate", annotate),
    sharedRoute("sessions.analyze", analyze),
  ],
  // An ephemeral session that waits for its browser waits no longer.
  services: [(app) => async () => app.sessions.close()],
};
