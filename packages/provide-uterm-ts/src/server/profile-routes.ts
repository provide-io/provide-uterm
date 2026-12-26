//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Saved connection targets over HTTP, and sessions opened from them.
 *
 * Port of the Python module `provide.uterm.server.routes.profiles`. A profile
 * is its maker's, and holds no password: whoever connects gives one, for that
 * session alone.
 */

import { randomUUID } from "node:crypto";
import { pyTruthy } from "../connectors/index.ts";
import { pyInt, pyStr, pyStrip } from "../pycompat/index.ts";
import { type ConnectionProfile, visibleProfiles } from "../serverconfig/index.ts";
import { auditEvent } from "./audit-event.ts";
import {
  type AppServices,
  perApp,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
  sharedRoute,
} from "./feature.ts";
import { ProfileStore, ProfileValidationError, profileFrom } from "./profile-store.ts";
import { jsonObject } from "./request-body.ts";
import { answered, INSUFFICIENT_PRIVILEGES, programsRefused, tenantNamed } from "./session-access.ts";

const storeOf = perApp(
  (app) => new ProfileStore(settingsOf<{ directory: string }>(app, "profiles").directory, app.clock),
);

/** The profile a request names, if its caller may use it or, to change it, that too. Or the refusal. */
async function profileOf(app: AppServices, call: RouteCall, toChange = false): Promise<ConnectionProfile | Response> {
  const { authorization } = app.hub;
  const profileId = call.params.profile_id as string;
  const unknown = refusal(404, `unknown profile: ${profileId}`);
  const profile = storeOf(app).get(profileId);
  // One of another tenant is answered as one that is not there.
  if (profile === undefined || !(await authorization.belongs(call.principal, profile))) {
    return unknown;
  }
  const may = toChange
    ? authorization.canMutateProfile(call.principal, profile)
    : authorization.canReadProfile(call.principal, profile);
  if (!(await may)) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  // As it is by now: whoever decided may have taken their time.
  return storeOf(app).get(profileId) ?? unknown;
}

/** `make` as an answer, or what is wrong with the profile it makes. */
function described(make: () => ConnectionProfile): Response {
  try {
    return Response.json(make());
  } catch (error) {
    if (error instanceof ProfileValidationError) {
      return refusal(422, error.message);
    }
    throw error;
  }
}

/** `prefix-` and twelve hex digits. */
const newId = (prefix: string): string => `${prefix}-${randomUUID().replaceAll("-", "").slice(0, 12)}`;

const stripped = (value: unknown): string => pyStrip(pyStr(value));

/** `GET /api/profiles`: one's own and the shared ones, and all of the tenant for an admin. */
async function list(app: AppServices, { principal }: RouteCall): Promise<Response> {
  const { authorization } = app.hub;
  const reader = (await authorization.isAdmin(principal)) ? undefined : principal.subject_id;
  const shown: ConnectionProfile[] = [];
  for (const profile of visibleProfiles(storeOf(app).all(), reader)) {
    if (
      (await authorization.canUseConnector(principal, profile.connector_type)) &&
      (await authorization.belongs(principal, profile))
    ) {
      shown.push(profile);
    }
  }
  return Response.json(shown);
}

/** `POST /api/profiles`. */
async function create(app: AppServices, { principal, request }: RouteCall): Promise<Response> {
  if (!(await app.hub.authorization.canCreateSession(principal))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const kind = pyStr(body.connector_type ?? null);
  if (!(await app.hub.authorization.canUseConnector(principal, kind))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const refused = (await programsRefused(app, principal, kind)) ?? tenantNamed(body);
  if (refused !== undefined) {
    return refused;
  }
  const given = (name: string): unknown => (pyTruthy(body[name] ?? null) ? body[name] : null);
  const text = (name: string): string | null => (given(name) === null ? null : stripped(given(name)) || null);
  const port = given("port");
  const whole = port === null ? null : pyInt(port);
  if (whole === undefined || typeof port === "boolean") {
    return refusal(422, "port must be a whole number");
  }
  const now = app.clock();
  const { connector_type = "ssh", input_mode = "open", visibility = "private", tags } = body;
  return described(() =>
    storeOf(app).add(
      profileFrom({
        profile_id: newId("profile"),
        owner: principal.subject_id,
        tenant_id: principal.tenant_id,
        name: stripped(given("name") ?? "Unnamed"),
        connector_type: pyStr(connector_type),
        host: text("host"),
        port: whole,
        username: text("username"),
        tags: Array.isArray(tags) ? tags.map(stripped).filter((tag) => tag !== "") : [],
        input_mode: pyStr(input_mode),
        recording_enabled: given("recording_enabled") !== null,
        visibility: pyStr(visibility),
        created_at: now,
        updated_at: now,
      }),
    ),
  );
}

/** `GET /api/profiles/{profile_id}`. */
async function read(app: AppServices, call: RouteCall): Promise<Response> {
  const profile = await profileOf(app, call);
  return profile instanceof Response ? profile : Response.json(profile);
}

/** `PUT /api/profiles/{profile_id}`: what may not change is passed over. */
async function update(app: AppServices, call: RouteCall): Promise<Response> {
  // Read first: between finding the profile and changing it nothing may happen.
  const body = await jsonObject(call.request);
  const profile = await profileOf(app, call, true);
  if (profile instanceof Response) {
    return profile;
  }
  return body instanceof Response ? body : (tenantNamed(body) ?? described(() => storeOf(app).update(profile, body)));
}

/** `DELETE /api/profiles/{profile_id}`. */
async function remove(app: AppServices, call: RouteCall): Promise<Response> {
  const profile = await profileOf(app, call, true);
  if (profile instanceof Response) {
    return profile;
  }
  storeOf(app).remove(profile.profile_id);
  return Response.json({ ok: true });
}

/** `POST /api/profiles/{profile_id}/connect`: a session to where the profile points, for its caller. */
async function connect(app: AppServices, call: RouteCall): Promise<Response> {
  const { principal, request } = call;
  const profile = await profileOf(app, call);
  if (profile instanceof Response) {
    return profile;
  }
  if (!(await app.hub.authorization.canCreateSession(principal))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const refused = (await programsRefused(app, principal, profile.connector_type)) ?? tenantNamed(body);
  if (refused !== undefined) {
    return refused;
  }
  const { host, port, username, name, connector_type, input_mode, tags, recording_enabled } = profile;
  const known = Object.entries({ host, port, username, password: body.password ?? null });
  const sessionId = newId("connect");
  return answered(async () => {
    const status = await app.sessions.create({
      session_id: sessionId,
      display_name: name,
      connector_type,
      connector_config: Object.fromEntries(known.filter(([, value]) => pyTruthy(value))),
      input_mode,
      tags,
      auto_start: true,
      ephemeral: true,
      visibility: "private",
      owner: principal.subject_id,
      tenant_id: principal.tenant_id,
      ...(recording_enabled ? { recording_enabled } : {}),
    });
    auditEvent(app, call, "session.create", sessionId, { profile_id: profile.profile_id });
    return { url: sessionPage(app, sessionId), ...status };
  });
}

/** Where a person finds a session. */
function sessionPage(app: AppServices, sessionId: string): string {
  const { app_path: path } = settingsOf<{ app_path: string }>(app, "ui");
  // The root is no prefix: a link that begins with two slashes leads elsewhere.
  return `${path === "/" ? "" : path}/session/${sessionId}`;
}

export const PROFILES: ServerFeature = {
  routes: [
    sharedRoute("profiles.list", list),
    sharedRoute("profiles.create", create),
    sharedRoute("profiles.get", read),
    sharedRoute("profiles.update", update),
    sharedRoute("profiles.delete", remove),
    sharedRoute("profiles.connect", connect),
  ],
};
