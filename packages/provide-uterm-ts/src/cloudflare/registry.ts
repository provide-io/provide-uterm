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
  SESSION_REGISTRY?: SessionRegistryKV;
}

/** What a session says about itself beyond its status. */
export interface SessionMeta {
  display_name?: string;
  created_at?: number;
  connector_type?: string;
  tags?: string[];
  owner?: string | null;
  visibility?: string;
}

/**
 * Whether somebody said what a session is, and who may see it.
 *
 * Whoever creates a session does. A worker that merely connects does not.
 */
export function isDescribed(entry: { visibility?: unknown }): boolean {
  return Boolean(entry.visibility);
}

/** Options for {@link updateKvSession}. */
export interface UpdateKvSessionOptions {
  connected: boolean | null;
  hijacked?: boolean;
  input_mode?: string;
  recording_enabled?: boolean;
  recording_available?: boolean;
  meta?: SessionMeta;
  remove_offline?: boolean;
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
  const entry: unknown = JSON.parse(raw);
  if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
    throw new SyntaxError("no session's entry");
  }
  return entry as Record<string, unknown>;
}

/** What is there to write over: nothing of an entry that is none. The next alarm tries again when the store fails. */
async function readForUpdate(env: RegistryEnv, workerId: string): Promise<Record<string, unknown> | undefined> {
  try {
    return (await readKvSession(env.SESSION_REGISTRY, workerId)) ?? {};
  } catch (error) {
    return error instanceof SyntaxError ? {} : undefined;
  }
}

/**
 * Write, or remove, this session's entry.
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
 */
export async function updateKvSession(
  env: RegistryEnv,
  workerId: string,
  options: UpdateKvSessionOptions,
): Promise<void> {
  if (options.connected === false && (options.remove_offline ?? true)) {
    // A stopped session leaves the fleet list rather than lingering in it.
    await deleteKvSession(env, workerId);
    return;
  }

  const existing = await readForUpdate(env, workerId);
  if (existing === undefined || options.still?.() === false) {
    return;
  }
  // No connection state means "leave it as it was" — a heartbeat that does
  // not know must not report the session as gone.
  const connected = options.connected ?? Boolean(existing.connected);
  const meta = options.meta ?? {};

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
    ? { ...existing, ...status, ...description, owner: meta.owner ?? null, visibility: meta.visibility }
    : { ...description, ...existing, ...status };

  // A network hop that may fail. The session goes on, and the next alarm writes again.
  await env.SESSION_REGISTRY?.put(sessionKey(workerId), JSON.stringify(entry)).catch(() => undefined);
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
      const shown = Object.entries(entry).filter(([key]) => !LIST_REDACT_KEYS.has(key));
      // One that nobody described is an admin's only.
      sessions.push({ owner: null, visibility: "private", ...Object.fromEntries(shown) });
    }
  }
  return sessions;
}
