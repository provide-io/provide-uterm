//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Sessions made in one request: a connection to somewhere, and a tunnel by which
 * somebody shares a session of their own machine.
 *
 * Port of the Python module `provide.uterm.server.routes.tunnels` and of the
 * short links of `provide.uterm.server.app.routes_wiring`.
 */

import { randomUUID } from "node:crypto";
import { pyTruthy } from "../connectors/overlay.ts";
import { workerArrival } from "../hub/index.ts";
import { pyStr, pyStrip } from "../pycompat/index.ts";
import { auditEvent } from "./audit-event.ts";
import {
  type AppServices,
  malformedId,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
  sharedRoute,
  unauthenticated,
} from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import { mountPrefix } from "./page-html.ts";
import { publicBaseUrl } from "./public-url.ts";
import { jsonObject, wholeNumber } from "./request-body.ts";
import { answered, INSUFFICIENT_PRIVILEGES, programsRefused, tenantNamed } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";
import { linkCookie } from "./share-link.ts";
import { type TunnelGrant, type TunnelSettings, tunnelsOf } from "./tunnels.ts";
import type { Visit } from "./withdrawal.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { serveTunnel } from "./ws/tunnel-socket.ts";
import { presentedWorkerToken } from "./ws/worker-socket.ts";

/** What a request may say of the session. All the rest is for its connector. */
const SESSION_FIELDS = new Set([
  "connector_type",
  "display_name",
  "input_mode",
  "tags",
  "auto_start",
  "visibility",
  "owner",
  "recording_enabled",
  "ephemeral",
]);

/** The shortest a tunnel's tokens may live, in seconds, and the longest as a multiple of the setting. */
const MIN_TTL_S = 60;
const MAX_TTL_FACTOR = 24;

const text = (value: unknown): string => pyStrip(pyStr(value));
const newId = (prefix: string): string => `${prefix}-${randomUUID().replaceAll("-", "").slice(0, 12)}`;
const appPrefix = (app: AppServices): string => mountPrefix(settingsOf<{ app_path: string }>(app, "ui").app_path);

/** The body of a request from somebody who may make sessions, or the refusal. */
async function wanted(
  app: AppServices,
  { principal, request }: RouteCall,
): Promise<Record<string, unknown> | Response> {
  return (await app.hub.authorization.canCreateSession(principal))
    ? jsonObject(request)
    : refusal(403, INSUFFICIENT_PRIVILEGES);
}

/** `POST /api/connect`: a session of the caller's that lasts as long as somebody looks at it. */
async function quickConnect(app: AppServices, call: RouteCall): Promise<Response> {
  const body = await wanted(app, call);
  if (body instanceof Response) {
    return body;
  }
  const { connector_type = "ssh", input_mode = "open", display_name, tags, recording_enabled } = body;
  const connectorType = pyStr(connector_type);
  if (!(await app.hub.authorization.canUseConnector(call.principal, connectorType))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const refused = (await programsRefused(app, call.principal, connectorType)) ?? tenantNamed(body);
  if (refused !== undefined) {
    return refused;
  }
  const sessionId = newId("connect");
  const session = {
    session_id: sessionId,
    display_name: (pyTruthy(display_name) && text(display_name)) || connectorType,
    connector_type: connectorType,
    connector_config: Object.fromEntries(Object.entries(body).filter(([name]) => !SESSION_FIELDS.has(name))),
    input_mode,
    tags: Array.isArray(tags) ? tags.map(text).filter((tag) => tag !== "") : [],
    auto_start: true,
    ephemeral: true,
    visibility: "private",
    owner: call.principal.subject_id,
    tenant_id: call.principal.tenant_id,
    ...(pyTruthy(recording_enabled) && { recording_enabled: true }),
  };
  return answered(async () => {
    const status = await app.sessions.create(session);
    // Nothing of what the connector was given: it may be a password.
    auditEvent(app, call, "session.create", sessionId, { connector_type: connectorType, ephemeral: true });
    return { url: `${appPrefix(app)}/session/${sessionId}`, ...status };
  });
}

/** What the program that shares is told, once. */
function links(app: AppServices, call: RouteCall, tunnelId: string, grant: TunnelGrant) {
  const base = publicBaseUrl(app, call);
  return {
    ws_endpoint: `${base.replace("http", "ws")}/tunnel/${tunnelId}`,
    worker_token: grant.workerToken,
    share_url: `${base}/s/${tunnelId}?invite=${grant.shareInvite}`,
    control_url: `${base}/s/${tunnelId}?invite=${grant.controlInvite}`,
    expires_at: grant.expiresAt,
  };
}

/** `POST /api/tunnels`: a session that a program elsewhere shares, and the links to it. */
async function createTunnel(app: AppServices, call: RouteCall): Promise<Response> {
  const body = await wanted(app, call);
  if (body instanceof Response) {
    return body;
  }
  const named = tenantNamed(body);
  if (named !== undefined) {
    return named;
  }
  const { token_ttl_s: defaultTtlS } = settingsOf<TunnelSettings>(app, "tunnel");
  const asked = wholeNumber(body, "ttl_s");
  if (asked instanceof Response) {
    return asked;
  }
  const ttlS = Math.max(MIN_TTL_S, Math.min(asked ?? defaultTtlS, defaultTtlS * MAX_TTL_FACTOR));
  const { tunnel_type = "terminal", display_name } = body;
  const type = pyStr(tunnel_type);
  const name = pyTruthy(display_name) ? text(display_name) : "tunnel";
  const tunnelId = newId("tunnel");
  return answered(async () => {
    // The caller's own, and private: whoever else is to see it needs a link.
    const session = {
      session_id: tunnelId,
      display_name: name,
      connector_type: "websocket",
      connector_config: { tunnel_type: type },
      input_mode: "open",
      auto_start: false,
      ephemeral: true,
      owner: call.principal.subject_id,
      tenant_id: call.principal.tenant_id,
      visibility: "private",
      recording_enabled: true,
    };
    await app.sessions.create(session, { dials: false });
    const grant = tunnelsOf(app).open(tunnelId, { type, ttlS, clientAddress: call.clientAddress });
    auditEvent(app, call, "tunnel.create", tunnelId, { tunnel_type: type, ttl_s: ttlS });
    return { tunnel_id: tunnelId, display_name: name, tunnel_type: type, ...links(app, call, tunnelId, grant) };
  });
}

/** Whether the links to a session are for the caller to replace and to take back. */
async function manages(
  { hub: { authorization } }: AppServices,
  { principal }: RouteCall,
  session: SessionDefinition,
): Promise<boolean> {
  return (
    (await authorization.belongs(principal, session)) &&
    ((await authorization.isAdmin(principal)) || (await authorization.isOwner(principal, session)))
  );
}

/**
 * `DELETE /api/tunnels/{tunnel_id}/tokens`: whoever has a link does not get in with it any more.
 *
 * A session of another tenant is answered as one that is gone, and keeps its tokens.
 */
async function revokeTokens(app: AppServices, call: RouteCall): Promise<Response> {
  const tunnelId = call.params.tunnel_id as string;
  const session = app.registry.definition(tunnelId);
  if (session !== undefined && !(await app.hub.authorization.canKnowOf(call.principal, session))) {
    return Response.json({ ok: true, session_id: tunnelId });
  }
  if (session !== undefined && !(await manages(app, call, session))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const found = tunnelsOf(app).end(tunnelId);
  app.hub.logger.info({ session_id: tunnelId, found }, "tunnel_token_revoked");
  auditEvent(app, call, "tunnel.tokens.revoke", tunnelId);
  return Response.json({ ok: true, session_id: tunnelId });
}

/** `POST /api/tunnels/{tunnel_id}/tokens/rotate`: new links and a new token, and the old ones are worth nothing. */
async function rotateTokens(app: AppServices, call: RouteCall): Promise<Response> {
  const tunnelId = call.params.tunnel_id as string;
  const session = app.registry.definition(tunnelId);
  if (session === undefined || !(await app.hub.authorization.canKnowOf(call.principal, session))) {
    return refusal(404, `unknown session: ${tunnelId}`);
  }
  if (!(await manages(app, call, session))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const type = tunnelsOf(app).typeOf(tunnelId);
  if (type === undefined) {
    return refusal(404, `no tunnel tokens for ${tunnelId}`);
  }
  const { token_ttl_s: ttlS } = settingsOf<TunnelSettings>(app, "tunnel");
  const grant = tunnelsOf(app).open(tunnelId, { type, ttlS, clientAddress: call.clientAddress });
  auditEvent(app, call, "tunnel.tokens.rotate", tunnelId);
  return Response.json({ tunnel_id: tunnelId, ...links(app, call, tunnelId, grant) });
}

/** `GET /s/{session_id}`: use up the invite of a link, and go to the page it is for without it. */
async function shortLink(app: AppServices, { params, url }: RouteCall): Promise<Response> {
  const sessionId = params.session_id as string;
  const malformed = malformedId(sessionId);
  if (malformed !== undefined) {
    return malformed;
  }
  const tunnels = tunnelsOf(app);
  let page = tunnels.typeOf(sessionId) === "http" ? "inspect" : "session";
  const headers = new Headers();
  const sent = url.searchParams.get("invite");
  if (sent) {
    const invite = tunnels.redeem(sessionId, sent);
    if (invite === undefined) {
      return refusal(403, "invalid or expired invite");
    }
    if (invite.role === "operator") {
      page = "operator";
    }
    // Only the configuration says whether it is for encrypted connections, and never a header.
    const { cookie_secure: secure, cookie_samesite: sameSite } = settingsOf<TunnelSettings>(app, "tunnel");
    headers.set(
      "set-cookie",
      `${linkCookie(sessionId)}=${invite.tunnelToken}; HttpOnly; Path=/; SameSite=${sameSite}${secure ? "; Secure" : ""}`,
    );
  }
  headers.set("location", `${appPrefix(app)}/${page}/${encodeURIComponent(sessionId)}`);
  return new Response(null, { status: 302, headers });
}

/** `/tunnel/{worker_id}`: where the program that shares a session connects. */
function openTunnel(app: AppServices, call: RouteCall): SocketHandler | Response {
  const { params, request, clientAddress } = call;
  const workerId = params.worker_id as string;
  const { hub, sessions } = app;
  const token = presentedWorkerToken(request.headers.get("authorization"));
  const tunnels = tunnelsOf(app);
  // Present, because the socket names a door.
  const visit = call.visit as Visit;
  // Whoever else may connect, a session that is shared takes nobody without a token of the two.
  const isShared = tunnels.typeOf(workerId) !== undefined;
  const isForAll = isShared ? hub.isWorkerToken(token) : hub.admitsWorker(token);
  const isAgent = !isForAll && tunnels.admitsAgent(workerId, token, clientAddress);
  if (!isForAll && !isAgent) {
    return malformedId(workerId) ?? unauthenticated();
  }
  const arrival = workerArrival();
  const onConnected = (connected: boolean) => sessions.setTunnelConnected(workerId, connected);
  return (
    malformedId(workerId) ??
    (async (connection) => {
      if (isAgent) {
        visit.agentToken = token;
        await visitsOf(app).settle(visit);
      } else {
        // Nothing that becomes of the tunnel's token is about this one.
        visitsOf(app).close(visit);
      }
      // One whose token was changed meanwhile is closed by now.
      if (visit.end === undefined) {
        await serveTunnel(hub, connection, {
          workerId,
          arrival,
          onConnected,
          terminal: !isShared || tunnels.typeOf(workerId) === "terminal",
        });
      }
    })
  );
}

export const TUNNELS: ServerFeature = {
  sockets: [{ template: "/tunnel/{worker_id}", door: "agent", open: openTunnel }],
  routes: [
    sharedRoute("tunnels.connect", quickConnect),
    sharedRoute("tunnels.create", createTunnel),
    sharedRoute("tunnels.revoke_token", revokeTokens),
    sharedRoute("tunnels.rotate_token", rotateTokens),
    { method: "GET", template: "/s/{session_id}", public: true, handle: shortLink },
  ],
};
