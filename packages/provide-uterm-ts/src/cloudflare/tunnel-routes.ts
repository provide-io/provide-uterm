//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Making a tunnel, and the tokens it is reached with.
 *
 * Port of `provide.uterm.cloudflare.api._tunnel_api`.
 *
 * A tunnel has three tokens: its agent's, one to look on with and one to drive
 * with. The registry holds their digests; they themselves are only in the
 * answer to whoever made them. The two for guests are not even there: a link
 * carries an invitation, which is good for one guest and a few minutes, and
 * which the session's object exchanges for the token. For that the registry has
 * the token too, but as only the invitation opens it.
 */

import { randomBytes } from "node:crypto";
import { getLogger } from "@provide-io/telemetry";
import { pyInt } from "../pycompat/index.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import { readBody } from "./body.ts";
import { type GlobalHandler, type GlobalRequest, noRegistry } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import { seal } from "./invitations.ts";
import { isAdminOf, isOwnerOf, isThereFor, mayMake } from "./jwt.ts";
import { readKvSession, type SessionRegistryKV, sessionKey } from "./registry.ts";
import { isAShell } from "./session-id.ts";
import { tellSession } from "./session-stub.ts";
import { wallNow } from "./workerd.ts";

/** How long somebody can follow a link, in seconds. */
export const TUNNEL_INVITE_TTL_S = 300;

/** The shortest that a tunnel's tokens can be asked to be good for, in seconds, and how many times the usual the longest is. */
const MIN_TTL_S = 60;
const MAX_TTL_TIMES = 24;

/** How many random bytes a tunnel's id and a token have. */
const TUNNEL_ID_BYTES = 6;
const TOKEN_BYTES = 32;

/** What a tunnel carries unless it is said, and what it carries when its guests see an inspector. */
const TERMINAL = "terminal";
const HTTP = "http";

/** What stands in an entry for each kind of guest while there is an invitation. */
const INVITE_FIELDS: readonly string[] = ["share", "control"].flatMap((kind) =>
  ["hash", "token", "expires_at"].map((field) => `${kind}_invite_${field}`),
);

const notThere = (): Response => jsonResponse({ error: "not found" }, 404);
const forbidden = (): Response => jsonResponse({ error: "forbidden" }, 403);

const newToken = (): string => randomBytes(TOKEN_BYTES).toString("base64url");

/** How long tokens are to be good for, or nothing when what was asked for is no whole number. */
function requestedTtl(asked: unknown, usual: number): number | undefined {
  if (typeof asked === "boolean") {
    return undefined;
  }
  const seconds = pyInt(asked ?? usual);
  return seconds === undefined ? undefined : Math.max(MIN_TTL_S, Math.min(seconds, usual * MAX_TTL_TIMES));
}

/** Give an entry new tokens and invitations, in the place of any it had, and say what they are. */
function issueTokens(
  entry: Record<string, unknown>,
  { request }: GlobalRequest,
  ttlS: number,
): Record<string, unknown> {
  const now = wallNow();
  const [worker, share, control] = [newToken(), newToken(), newToken()];
  const [shareInvite, controlInvite] = [newToken(), newToken()];
  const inviteExpiresAt = now + TUNNEL_INVITE_TTL_S;
  Object.assign(entry, {
    worker_token_hash: hashToken(worker),
    share_token_hash: hashToken(share),
    control_token_hash: hashToken(control),
    expires_at: now + ttlS,
    issued_ip: request.headers.get("CF-Connecting-IP") ?? "",
    share_page: entry.tunnel_type === HTTP ? "inspect" : "session",
    share_invite_hash: hashToken(shareInvite),
    share_invite_token: seal(share, shareInvite),
    share_invite_expires_at: inviteExpiresAt,
    control_invite_hash: hashToken(controlInvite),
    control_invite_token: seal(control, controlInvite),
    control_invite_expires_at: inviteExpiresAt,
  });
  const tunnelId = String(entry.session_id);
  const link = `${new URL(request.url).origin}/s/${tunnelId}?invite=`;
  return {
    tunnel_id: tunnelId,
    ws_endpoint: `/tunnel/${tunnelId}`,
    worker_token: worker,
    share_url: `${link}${shareInvite}`,
    control_url: `${link}${controlInvite}`,
    expires_at: entry.expires_at,
  };
}

const store = async (kv: SessionRegistryKV, entry: Record<string, unknown>): Promise<void> =>
  await kv.put(sessionKey(String(entry.session_id)), JSON.stringify(entry));

/** Make a tunnel for an agent to come to. It is the caller's, and private: guests come by their links. */
const createTunnel: GlobalHandler = async (asked) => {
  if (!mayMake(asked.principal)) {
    return forbidden();
  }
  const { fields, refusal } = await readBody(asked.request, {
    tunnel_type: "string",
    display_name: "string",
    tags: "strings",
  });
  if (refusal !== undefined) {
    return refusal;
  }
  if (fields.tags === null) {
    return jsonResponse({ error: "tags must be a list of strings" }, 422);
  }
  const ttlS = requestedTtl(fields.ttl_s, asked.config.tunnel_token_ttl_s);
  if (ttlS === undefined) {
    return jsonResponse({ error: "ttl_s must be a whole number" }, 422);
  }
  const kv = asked.env.SESSION_REGISTRY;
  if (kv === undefined) {
    return noRegistry();
  }
  const tunnelId = `tunnel-${randomBytes(TUNNEL_ID_BYTES).toString("hex")}`;
  const tunnelType = fields.tunnel_type ?? TERMINAL;
  const entry: Record<string, unknown> = {
    session_id: tunnelId,
    display_name: fields.display_name || tunnelId,
    created_at: wallNow(),
    connector_type: `tunnel:${tunnelType}`,
    lifecycle_state: "waiting",
    input_mode: "open",
    connected: false,
    auto_start: false,
    tags: fields.tags ?? [],
    recording_enabled: true,
    recording_available: false,
    owner: asked.principal.subjectId,
    tenant_id: asked.principal.tenantId ?? null,
    visibility: "private",
    last_error: null,
    hijacked: false,
    tunnel_type: tunnelType,
  };
  const issued = issueTokens(entry, asked, ttlS);
  await store(kv, entry);
  return jsonResponse({ ...issued, display_name: entry.display_name, tunnel_type: tunnelType });
};

/**
 * Tell a session's object that its tokens are about to change.
 *
 * The object writes its status into the same entry, and the registry may show
 * for another minute what was there before. So it is told first, and neither
 * lets the old tokens in nor writes them back.
 */
async function announce({ env, request }: GlobalRequest, entry: Record<string, unknown>): Promise<void> {
  const id = String(entry.session_id);
  const told = await tellSession(env, request.url, id, "credentials", { credentials_at: entry.credentials_at }).catch(
    () => undefined,
  );
  if (told?.status !== 200) {
    getLogger("provide.uterm.cloudflare").warn({}, "worker_token_refresh_failed");
  }
}

/** Change a tunnel's entry, for its owner or an admin. */
const changing =
  (change: (entry: Record<string, unknown>, asked: GlobalRequest) => Record<string, unknown>): GlobalHandler =>
  async (asked) => {
    const { env, params, principal } = asked;
    const kv = env.SESSION_REGISTRY;
    if (kv === undefined) {
      return noRegistry();
    }
    const id = String(params.tunnel_id);
    let entry: Record<string, unknown> | undefined;
    try {
      entry = isAShell(id) ? undefined : await readKvSession(kv, id);
    } catch (error) {
      return error instanceof SyntaxError
        ? jsonResponse({ error: "corrupt entry" }, 500)
        : jsonResponse({ error: "registry_unavailable" }, 503);
    }
    const session = { ...entry, session_id: id };
    if (entry === undefined || !isThereFor(principal, session)) {
      return notThere();
    }
    if (!isOwnerOf(principal, session) && !isAdminOf(principal, session)) {
      return forbidden();
    }
    // A session that is no tunnel has no tokens, and gets none here.
    if (entry.tunnel_type === undefined) {
      return notThere();
    }
    const answer = change(entry, asked);
    entry.credentials_at = wallNow();
    await announce(asked, entry);
    await store(kv, entry);
    return jsonResponse(answer);
  };

const revokeTokens = changing((entry) => {
  Object.assign(entry, { worker_token_hash: null, share_token_hash: null, control_token_hash: null, revoked: true });
  for (const field of INVITE_FIELDS) {
    delete entry[field];
  }
  return { ok: true, session_id: entry.session_id };
});

const rotateTokens = changing((entry, asked) => {
  delete entry.revoked;
  return issueTokens(entry, asked, asked.config.tunnel_token_ttl_s);
});

/** What the Worker answers for about tunnels, by capability. */
export const TUNNEL_CAPABILITIES: Readonly<Record<string, GlobalHandler>> = {
  "tunnels.create": createTunnel,
  "tunnels.revoke_token": revokeTokens,
  "tunnels.rotate_token": rotateTokens,
};
