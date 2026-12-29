//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Fleet-wide session registry backed by Cloudflare KV.
 *
 * Port of the Python module `provide.uterm.cloudflare.state.registry`.
 *
 * Every Durable Object writes its own status here, and the Default Worker
 * reads the lot back to answer "what sessions exist". The store is eventually
 * consistent, so a listing can be a minute or so behind for the global
 * network and under a second within one colo.
 *
 * Every call degrades rather than raising. This is a network hop: a status
 * write that could not land must not take the session down with it, and one
 * unreadable entry must not cost the whole listing.
 */

/** One page of a listing. */
export interface KeyPage {
  keys: ReadonlyArray<{ name: string }>;
  list_complete?: boolean;
  /** Where the next page begins. */
  cursor?: string | undefined;
}

/** The key-value store a Worker is bound to. */
export interface SessionRegistryKV {
  get(key: string): Promise<string | null>;
  put(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
  list(options: { prefix: string; cursor?: string | undefined }): Promise<KeyPage>;
}

/** A Worker environment, which may or may not have a registry bound. */
export interface RegistryEnv {
  SESSION_REGISTRY?: SessionRegistryKV | undefined;
}

/** What a session says about itself beyond its status. */
export interface SessionMeta {
  input_mode?: string | undefined;
  display_name?: string;
  created_at?: number;
  connector_type?: string;
  tags?: string[];
  owner?: string | null;
  /** The tenant that it is of. It and its owner are said by who makes it, and by nobody else. */
  tenant_id?: string | null;
  visibility?: string;
  /** The page that guests of a tunnel are sent to. */
  share_page?: string;
}

/**
 * Whether somebody said what a session is, and who may see it.
 *
 * Whoever creates a session does. A worker that merely connects does not.
 */
export function isDescribed(entry: { visibility?: unknown }): boolean {
  return Boolean(entry.visibility);
}

/**
 * Whether an entry is of a session of another tenant than this one, both of which somebody described.
 *
 * The id of a login says who and where, so it can be used again.
 */
export function isOfAnother(entry: Record<string, unknown>, session: SessionMeta): boolean {
  return isDescribed(entry) && isDescribed(session) && (entry.tenant_id ?? null) !== (session.tenant_id ?? null);
}

/**
 * Whether an entry is from before the tokens of its tunnel were changed.
 *
 * The registry shows for up to a minute what was there before. Whoever writes
 * such an entry back brings revoked tokens back to life. What is not there is
 * not old: that session was deleted.
 */
export function isOutdated(entry: Record<string, unknown>, credentialsAt: number): boolean {
  return Object.keys(entry).length > 0 && Number(entry.credentials_at ?? 0) < credentialsAt;
}

/** Options for {@link updateKvSession}. */
export interface UpdateKvSessionOptions {
  connected: boolean | null;
  hijacked?: boolean;
  input_mode?: string;
  recording_enabled?: boolean;
  recording_available?: boolean;
  meta?: SessionMeta;
  /** When the tokens of its tunnel were changed last, in seconds since the epoch. */
  credentials_at?: number;
  /** Asked once the entry was read, which takes a while, whether it is still to be written. */
  still?: () => boolean;
}

/** How often the alarm rewrites a live entry. */
export const KV_REFRESH_S = 60;

/** What every session document's key begins with. */
export const SESSION_KEY_PREFIX = "session:";

/**
 * Fields that must never leave in a fleet listing.
 *
 * Token material and invite secrets live in the same document, because a
 * Durable Object needs them to bootstrap a tunnel. Handing them out in a list
 * response would be a long-lived credential loose during the invite window.
 */
const LIST_REDACT_KEYS: ReadonlySet<string> = new Set([
  "share_invite_token",
  "control_invite_token",
  "share_token",
  "control_token",
  "worker_token",
  "worker_token_hash",
  "share_token_hash",
  "control_token_hash",
  "share_invite_hash",
  "control_invite_hash",
]);

/** An entry without what its tunnel is opened with. */
const redacted = (entry: Record<string, unknown>): Record<string, unknown> =>
  Object.fromEntries(Object.entries(entry).filter(([key]) => !LIST_REDACT_KEYS.has(key)));

/** One session's key. */
export function sessionKey(workerId: string): string {
  return `${SESSION_KEY_PREFIX}${workerId}`;
}

/**
 * Read one session's entry, as it is stored: with what a listing leaves out.
 *
 * @returns Nothing for a session, or a registry, that is not there.
 * @throws SyntaxError if it is no entry, and whatever the store does. That is
 *   not the same as absent: what somebody would write over it may be the
 *   digests of a tunnel's tokens.
 */
export async function readKvSession(
  kv: SessionRegistryKV | undefined,
  sessionId: string,
): Promise<Record<string, unknown> | undefined> {
  const raw = await kv?.get(sessionKey(sessionId));
  if (!raw) {
    return undefined;
  }
  return parseEntry(raw);
}

/** The same for whoever may write over it. What is no entry is nobody's. @throws Whatever the store does. */
export async function readIfEntry(
  kv: SessionRegistryKV | undefined,
  sessionId: string,
): Promise<Record<string, unknown> | undefined> {
  return await readKvSession(kv, sessionId).catch((error: unknown) => {
    if (error instanceof SyntaxError) {
      return undefined;
    }
    throw error;
  });
}

/** @throws SyntaxError if it is no entry. */
function parseEntry(raw: string): Record<string, unknown> {
  const entry: unknown = JSON.parse(raw);
  if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
    throw new SyntaxError("no session's entry");
  }
  return entry as Record<string, unknown>;
}

/** An entry as it is stored, without what its tunnel is opened with. What is no entry has nothing of the kind. */
export function withoutSecrets(raw: string): string {
  try {
    return JSON.stringify(redacted(parseEntry(raw)));
  } catch {
    return raw;
  }
}

/** What is there to write over: nothing of an entry that is none, and no answer when the store fails. */
async function readForUpdate(kv: SessionRegistryKV, workerId: string): Promise<Record<string, unknown> | undefined> {
  try {
    return (await readKvSession(kv, workerId)) ?? {};
  } catch (error) {
    return error instanceof SyntaxError ? {} : undefined;
  }
}

/** Whether an entry is there for nothing but a worker's connection. */
function isOnlyConnected(entry: Record<string, unknown>, meta: SessionMeta): boolean {
  return !(isDescribed(meta) || isDescribed(entry) || Object.keys(entry).some((name) => LIST_REDACT_KEYS.has(name)));
}

/**
 * Write this session's status to its entry.
 *
 * The entry outlives the worker's connection: the digests of a tunnel's tokens
 * are in it, and its agent comes back with one. Only what is there for nothing
 * but that connection goes with it. An entry that is gone when the worker
 * leaves was deleted, and is not written again.
 *
 * A read-modify-write, not an overwrite. The tunnel API keeps credential
 * hashes, a revoked flag, expiry and one-time invites in this same key, and
 * this runs every sixty seconds from the alarm — a blind write nulled tunnel,
 * share and control auth about a minute after every worker reconnect. The
 * status fields go *over* what is there, so create, revoke and rotate stay
 * authoritative for the credentials while this stays authoritative for the
 * status.
 *
 * What the session is goes along only if `meta` is a description. An object
 * that did not learn it must not write what it assumes over the entry of
 * whoever created the session.
 *
 * Does nothing when no registry is bound, which is how a deployment without
 * one runs at all.
 *
 * @returns Whether that is all. It has to be said again later when the
 *   registry cannot be read or written, or shows an entry from before the
 *   tunnel's tokens were changed, or that of another tenant's session.
 */
export async function updateKvSession(
  env: RegistryEnv,
  workerId: string,
  options: UpdateKvSessionOptions,
): Promise<boolean> {
  const { SESSION_REGISTRY: kv } = env;
  if (kv === undefined) {
    return true;
  }
  const existing = await readForUpdate(kv, workerId);
  if (options.still?.() === false) {
    return true;
  }
  const meta = options.meta ?? {};
  if (existing === undefined || isOutdated(existing, options.credentials_at ?? 0) || isOfAnother(existing, meta)) {
    return false;
  }
  if (options.connected === false) {
    if (Object.keys(existing).length === 0) {
      return true;
    }
    if (isOnlyConnected(existing, meta)) {
      await deleteKvSession(env, workerId);
      return true;
    }
  }
  // No connection state means "leave it as it was" — a heartbeat that does
  // not know must not report the session as gone.
  const connected = options.connected ?? Boolean(existing.connected);

  const status: Record<string, unknown> = {
    session_id: workerId,
    lifecycle_state: connected ? "running" : "stopped",
    input_mode: options.input_mode ?? "hijack",
    connected,
    auto_start: false,
    recording_enabled: options.recording_enabled ?? true,
    recording_available: options.recording_available ?? false,
    last_error: null,
    hijacked: options.hijacked ?? false,
  };
  const description: Record<string, unknown> = {
    display_name: meta.display_name || workerId,
    created_at: meta.created_at || 0,
    connector_type: meta.connector_type || "unknown",
    tags: meta.tags ?? [],
  };
  const entry = isDescribed(meta)
    ? {
        ...existing,
        ...status,
        ...description,
        owner: meta.owner ?? null,
        tenant_id: meta.tenant_id ?? null,
        visibility: meta.visibility,
      }
    : { ...existing, ...description, ...existing, ...status };

  const written = JSON.stringify(entry);
  if (written === JSON.stringify(existing)) {
    // An alarm asks for this every minute, and a write costs more than a read.
    return true;
  }
  return await kv.put(sessionKey(workerId), written).then(
    () => true,
    () => false,
  );
}

/** Remove one session's entry, if the store takes it. */
export async function deleteKvSession(env: RegistryEnv, workerId: string): Promise<void> {
  await env.SESSION_REGISTRY?.delete(sessionKey(workerId)).catch(() => undefined);
}

/**
 * Every key that starts with a prefix.
 *
 * The store hands out a thousand at a time, and says where to go on.
 *
 * @throws Whatever the store does.
 */
export async function listKeys(kv: SessionRegistryKV | undefined, prefix: string): Promise<string[]> {
  const names: string[] = [];
  let cursor: string | undefined;
  let more: string | undefined;
  do {
    cursor = more;
    const page = await kv?.list({ prefix, cursor });
    names.push(...(page?.keys ?? []).map(({ name }) => name));
    more = page?.list_complete === false ? page.cursor : undefined;
    // The same place again would be asked for without an end.
  } while (more && more !== cursor);
  return names;
}

/**
 * Every session's entry, with credential material stripped.
 *
 * One unreadable entry is stepped over rather than costing the listing.
 */
export async function listKvSessions({ SESSION_REGISTRY: kv }: RegistryEnv): Promise<Array<Record<string, unknown>>> {
  let names: string[];
  try {
    names = await listKeys(kv, SESSION_KEY_PREFIX);
  } catch {
    return [];
  }
  const sessions: Array<Record<string, unknown>> = [];
  for (const name of names) {
    // A corrupt document costs itself, not the listing.
    const entry = await readKvSession(kv, name.slice(SESSION_KEY_PREFIX.length)).catch(() => undefined);
    if (entry !== undefined) {
      // One that nobody described is an admin's only.
      sessions.push({ owner: null, tenant_id: null, visibility: "private", ...redacted(entry) });
    }
  }
  return sessions;
}
