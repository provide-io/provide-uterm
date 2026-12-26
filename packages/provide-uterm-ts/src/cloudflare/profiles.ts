//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Connection profiles, which are kept in the registry beside the sessions.
 *
 * Port of `provide.uterm.cloudflare.api._profiles`. A profile is its owner's
 * and its admins', and others of its tenant may at most look at it and connect
 * by it. No password is kept.
 */

import { randomBytes } from "node:crypto";
import { type BodyFields, readBody } from "./body.ts";
import { createSession, type GlobalHandler, type GlobalRequest, mayConnectBy, noRegistry } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import { isAdminOf, isOwnerOf, mayMake, type Principal, reaches } from "./jwt.ts";
import { listKeys, type SessionRegistryKV } from "./registry.ts";
import { wallNow } from "./workerd.ts";

/** What precedes a profile's id in its key. */
const KEY_PREFIX = "profile:";

/** How many random bytes a new profile's id has. */
const PROFILE_ID_BYTES = 6;

/** What an owner may change of a profile. */
const MUTABLE_FIELDS: BodyFields = {
  name: "string",
  host: "string",
  port: "port",
  username: "string",
  tags: "strings",
  input_mode: "string",
  recording_enabled: "flag",
  visibility: "string",
};

/** What a profile can be made of. */
const FIELDS: BodyFields = { connector_type: "string", ...MUTABLE_FIELDS };

/** What a profile can connect with. */
const CONNECTOR_TYPES: ReadonlySet<unknown> = new Set(["ssh", "telnet", "websocket", "ushell", "shell"]);

type Profile = Record<string, unknown>;

const problem = (detail: string, status: number): Response => jsonResponse({ detail }, status);

/** Whether a profile is somebody's, or they are an admin of its tenant. One of a shell is there for admins of all only. */
const mayChange = (profile: Profile, principal: Principal): boolean =>
  (isOwnerOf(principal, profile) || isAdminOf(principal, profile)) && mayConnectBy(profile.connector_type, principal);

/** Whether somebody may look at a profile. */
const mayUse = (profile: Profile, principal: Principal): boolean =>
  mayChange(profile, principal) || (profile.visibility === "shared" && mayConnectBy(profile.connector_type, principal));

/** A profile, or nothing where there is none that can be read. */
async function load(kv: SessionRegistryKV, key: string): Promise<Profile | undefined> {
  try {
    // Where there is none, this is the text "null".
    const profile: unknown = JSON.parse(String(await kv.get(key)));
    return typeof profile === "object" && profile !== null ? (profile as Profile) : undefined;
  } catch (error) {
    if (error instanceof SyntaxError) {
      return undefined;
    }
    throw error;
  }
}

const save = async (kv: SessionRegistryKV, profile: Profile): Promise<void> =>
  await kv.put(`${KEY_PREFIX}${profile.profile_id}`, JSON.stringify(profile));

/** Answers for the profiles, with the registry they are in. */
type ProfilesHandler = (asked: GlobalRequest, kv: SessionRegistryKV) => Promise<Response>;

/** Answers for one profile. */
type ProfileHandler = (asked: GlobalRequest, kv: SessionRegistryKV, profile: Profile) => Promise<Response>;

const withRegistry =
  (handler: ProfilesHandler): GlobalHandler =>
  async (asked) => {
    const kv = asked.env.SESSION_REGISTRY;
    return kv === undefined ? noRegistry() : await handler(asked, kv);
  };

/** Whether somebody may make a session by a profile. */
const mayConnect = (profile: Profile, principal: Principal): boolean =>
  mayUse(profile, principal) && mayMake(principal);

/** Have a handler answer to those who may. */
const withProfile = (handler: ProfileHandler, allowed: typeof mayUse): GlobalHandler =>
  withRegistry(async (asked, kv) => {
    const id = asked.params.profile_id as string;
    const profile = await load(kv, `${KEY_PREFIX}${id}`);
    // One of another tenant is not there.
    if (profile === undefined || !reaches(asked.principal, profile)) {
      return problem(`unknown profile: ${id}`, 404);
    }
    if (!allowed(profile, asked.principal)) {
      return problem("insufficient privileges", 403);
    }
    return await handler(asked, kv, profile);
  });

/** The caller's profiles, and those that others share. */
const listProfiles: ProfilesHandler = async ({ principal }, kv) => {
  const profiles: Profile[] = [];
  for (const key of await listKeys(kv, KEY_PREFIX)) {
    const profile = await load(kv, key);
    if (profile !== undefined && reaches(principal, profile) && mayUse(profile, principal)) {
      profiles.push(profile);
    }
  }
  return jsonResponse(profiles);
};

const createProfile: ProfilesHandler = async ({ request, principal }, kv) => {
  const { fields, refusal } = await readBody(request, FIELDS, "detail");
  if (refusal !== undefined) {
    return refusal;
  }
  const connectorType = fields.connector_type || "ssh";
  if (!CONNECTOR_TYPES.has(connectorType)) {
    return problem(`invalid connector_type: ${connectorType}`, 422);
  }
  if (!mayMake(principal) || !mayConnectBy(connectorType, principal)) {
    return problem("insufficient privileges", 403);
  }
  const now = wallNow();
  const profile = {
    profile_id: `profile-${randomBytes(PROFILE_ID_BYTES).toString("hex")}`,
    owner: principal.subjectId,
    tenant_id: principal.tenantId ?? null,
    name: fields.name || "Unnamed",
    connector_type: connectorType,
    host: fields.host ?? null,
    port: fields.port ?? null,
    username: fields.username ?? null,
    tags: fields.tags ?? [],
    input_mode: fields.input_mode || "open",
    recording_enabled: fields.recording_enabled ?? false,
    visibility: fields.visibility || "private",
    created_at: now,
    updated_at: now,
  };
  await save(kv, profile);
  return jsonResponse(profile);
};

const updateProfile: ProfileHandler = async ({ request }, kv, profile) => {
  const { fields, refusal } = await readBody(request, FIELDS, "detail");
  if (refusal !== undefined) {
    return refusal;
  }
  const changes = Object.entries(fields).filter(([name]) => Object.hasOwn(MUTABLE_FIELDS, name));
  const changed = { ...profile, ...Object.fromEntries(changes), updated_at: wallNow() };
  await save(kv, changed);
  return jsonResponse(changed);
};

const deleteProfile: ProfileHandler = async ({ params }, kv) => {
  await kv.delete(`${KEY_PREFIX}${params.profile_id}`);
  return jsonResponse({ ok: true });
};

/**
 * Make a session of the caller's by a profile.
 *
 * Nothing of the body is stored: what it can say is a password.
 */
const connectProfile: ProfileHandler = async ({ request, principal }, kv, profile) => {
  const { refusal } = await readBody(request, {}, "detail");
  if (refusal !== undefined) {
    return refusal;
  }
  const config = Object.entries({ host: profile.host, port: profile.port, username: profile.username });
  return await createSession(kv, principal, {
    ...(profile.name ? { display_name: profile.name } : {}),
    connector_type: profile.connector_type || "shell",
    connector_config: Object.fromEntries(config.filter(([, value]) => value)),
    input_mode: profile.input_mode || "open",
    tags: profile.tags ?? [],
    recording_enabled: profile.recording_enabled ?? false,
  });
};

/** What is answered about profiles, by capability. */
export const PROFILE_CAPABILITIES: Readonly<Record<string, GlobalHandler>> = {
  "profiles.list": withRegistry(listProfiles),
  "profiles.create": withRegistry(createProfile),
  "profiles.get": withProfile(async (_asked, _kv, profile) => jsonResponse(profile), mayUse),
  "profiles.update": withProfile(updateProfile, mayChange),
  "profiles.delete": withProfile(deleteProfile, mayChange),
  "profiles.connect": withProfile(connectProfile, mayConnect),
};
