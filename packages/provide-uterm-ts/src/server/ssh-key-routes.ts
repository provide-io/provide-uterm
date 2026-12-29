//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Registering the SSH keys that people log in with through a gateway:
 * `/api/ssh-keys`, and the page for it.
 *
 * The rules are those of `docs/decisions/ard-ssh-gateway-login.md`. Port of the Python
 * module `provide.uterm.server.routes.ssh_keys`. A server without gateways does
 * not have these routes.
 */

import type { SshKeyRecord } from "../controlplane/index.ts";
import {
  cleanName,
  isPlainText,
  MAX_KEY_NAME_CHARS,
  type PublicKey,
  parsePublicKey,
  type SshKeyTextError,
} from "../sshlogin/index.ts";
import { auditEvent } from "./audit-event.ts";
import { type AppServices, type FeatureRoute, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
import type { GatewayLogins } from "./gateway-login.ts";
import { gatewayLoginsOf } from "./gateways.ts";
import { QueryReader, validationFailure } from "./query-params.ts";
import { jsonObject } from "./request-body.ts";
import { decoded } from "./route-binding.ts";
import {
  type GivenKey,
  isNoPerson,
  isOrdinarySignIn,
  MAX_KEY_LIFETIME_S,
  MIN_KEY_LIFETIME_S,
  type SshKeys,
  SshKeyTakenError,
  TooManySshKeysError,
} from "./ssh-keys.ts";

type Body = Readonly<Record<string, unknown>>;

const OWN_FIELDS = ["public_key", "name"];
/** What makes it a key for somebody else. All three are given, or none. */
const GIVEN_FIELDS = ["subject", "role", "expires_in_s"];
const ROLES: readonly unknown[] = ["viewer", "operator", "admin"];
const MAX_SUBJECT_CHARS = 256;

/** The logins of a server that has gateways, as every one here has. */
const loginsOf = (app: AppServices) => gatewayLoginsOf(app) as GatewayLogins;

/** What is said of a key. */
const shown = (keys: SshKeys, record: SshKeyRecord) => ({
  fingerprint: record.fingerprint,
  public_key: record.publicKey,
  key_type: record.keyType,
  name: record.name,
  subject_id: record.subjectId,
  tenant_id: record.tenantId ?? null,
  role: record.role,
  created_at: record.createdAt,
  created_by: record.createdBy,
  last_seen_at: record.lastSeenAt,
  last_used_at: record.lastUsedAt ?? null,
  expires_at: record.expiresAt ?? null,
  refused: keys.whyRefused(record) ?? null,
});

/** Write down what was done to a key. */
function write(app: AppServices, call: RouteCall, action: string, record: SshKeyRecord, more: Body = {}): void {
  auditEvent(app, call, action, "", {
    fingerprint: record.fingerprint,
    subject: record.subjectId,
    tenant_id: record.tenantId ?? null,
    name: record.name,
    ...more,
  });
}

/** The caller's own keys or, for an admin who asks, those of their tenant: all, if they have none. */
async function list(app: AppServices, { principal, url }: RouteCall): Promise<Response> {
  const query = new QueryReader(url.searchParams);
  const everybody = query.flag("all", false);
  if (query.errors.length > 0) {
    return validationFailure(query.errors);
  }
  if (everybody && !(await app.hub.authorization.isAdmin(principal))) {
    return refusal(403, "admin role required");
  }
  const { keys } = loginsOf(app);
  return Response.json((await keys.listFor(principal, everybody)).map((record) => shown(keys, record)));
}

/** The key in a request, or the refusal. */
function keyIn({ public_key: line }: Body): PublicKey | Response {
  if (typeof line !== "string") {
    return refusal(422, "public_key must be the line of a public key");
  }
  try {
    return parsePublicKey(line);
  } catch (error) {
    return refusal(422, (error as SshKeyTextError).message);
  }
}

/** Whether `text` can be who somebody signs in as. */
function mayBeAPerson(text: unknown): text is string {
  return typeof text === "string" && isPlainText(text, MAX_SUBJECT_CHARS) && !isNoPerson(text);
}

/** Whom an admin gives a key to, what it may do and for how long: all of it has to be said. */
function givenIn({ subject, role, expires_in_s: expiresInS }: Body): GivenKey | Response {
  if (!mayBeAPerson(subject)) {
    return refusal(422, "subject must name the person or the program");
  }
  if (!ROLES.includes(role)) {
    return refusal(422, "role must be viewer, operator or admin");
  }
  const isLifetime =
    Number.isInteger(expiresInS) &&
    (expiresInS as number) >= MIN_KEY_LIFETIME_S &&
    (expiresInS as number) <= MAX_KEY_LIFETIME_S;
  return isLifetime
    ? { subjectId: subject, role: role as string, expiresInS: expiresInS as number }
    : refusal(422, `expires_in_s must be a whole number from ${MIN_KEY_LIFETIME_S} to ${MAX_KEY_LIFETIME_S}`);
}

/** Register a key: the caller's own or, if they are an admin, somebody else's. */
async function add(app: AppServices, call: RouteCall): Promise<Response> {
  const { principal, request } = call;
  if (!isOrdinarySignIn(principal) || request.headers.has("x-api-key")) {
    return refusal(403, "sign in yourself to add an SSH key");
  }
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const isGiven = GIVEN_FIELDS.some((field) => field in body);
  if (isGiven && !(await app.hub.authorization.isAdmin(principal))) {
    return refusal(403, "admin role required");
  }
  if (!Object.keys(body).every((field) => OWN_FIELDS.includes(field) || GIVEN_FIELDS.includes(field))) {
    return refusal(422, "only public_key, name, subject, role and expires_in_s are taken");
  }
  const key = keyIn(body);
  if (key instanceof Response) {
    return key;
  }
  const name = typeof body.name === "string" ? cleanName(body.name) : undefined;
  if (name === undefined) {
    return refusal(422, `name must be 1 to ${MAX_KEY_NAME_CHARS} visible characters`);
  }
  const given = isGiven ? givenIn(body) : undefined;
  if (given instanceof Response) {
    return given;
  }
  const { keys } = loginsOf(app);
  try {
    const record = await (given ? keys.addFor(principal, key, name, given) : keys.addOwn(principal, key, name));
    write(app, call, "ssh_key.add", record, { role: record.role, expires_at: record.expiresAt ?? null });
    return Response.json(shown(keys, record));
  } catch (error) {
    if (error instanceof SshKeyTakenError || error instanceof TooManySshKeysError) {
      return refusal(409, error.message);
    }
    throw error;
  }
}

/** Remove a key, and end what was opened with it. */
async function remove(app: AppServices, call: RouteCall): Promise<Response> {
  const { principal, params } = call;
  const isAdmin = await app.hub.authorization.isAdmin(principal);
  if (!isAdmin && !isOrdinarySignIn(principal)) {
    return refusal(403, "sign in yourself to remove an SSH key");
  }
  const logins = loginsOf(app);
  // A fingerprint may hold a slash, encoded or not.
  const fingerprint = decoded(params.fingerprint as string);
  const record = await logins.keys.remove(fingerprint, principal, isAdmin);
  if (record === undefined) {
    return refusal(404, "unknown SSH key");
  }
  write(app, call, "ssh_key.remove", record);
  await logins.recheck();
  return Response.json({ ok: true, fingerprint });
}

const ROUTES: readonly FeatureRoute[] = [
  { method: "GET", template: "/api/ssh-keys", handle: list },
  { method: "POST", template: "/api/ssh-keys", handle: add },
  { method: "DELETE", template: "/api/ssh-keys/{*fingerprint}", handle: remove },
];

/** The registered keys. */
export const SSH_KEYS: ServerFeature = {
  mounted: (app) => (gatewayLoginsOf(app) === undefined ? [] : ROUTES),
};
