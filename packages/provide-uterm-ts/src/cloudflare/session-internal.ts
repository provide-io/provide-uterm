//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What only the Worker itself asks of a session's object.
 *
 * Port of `_redeem_tunnel_invite`, `_take_other_credentials` and `_take_login` from
 * `provide.uterm.cloudflare.do.session_runtime.fetch`.
 *
 * The first two are about the tokens of a tunnel. The registry holds what they are, but
 * it goes on showing for a minute what was there before. So the object keeps
 * what must not be forgotten: which invitations were used, and when the tokens
 * were changed last.
 */

import { readText } from "./body.ts";
import { jsonResponse } from "./http.ts";
import { guestPage, INVITATIONS, isFor, unseal } from "./invitations.ts";
import { isOfAnother, isOutdated, KV_REFRESH_S, readKvSession } from "./registry.ts";
import type { Session } from "./session.ts";
import {
  INVITE_REDEEM_HEADER,
  type InternalAction,
  internalRequest,
  inviteRedemptionAllowed,
} from "./session-fetch.ts";
import { CREDENTIALS_AT } from "./session-state.ts";
import { endWithoutRight } from "./withdrawal.ts";
import { wallNow } from "./workerd.ts";

/** Where a session's object keeps which invitation of each role was used. */
const CONSUMED = "_consumed_invite_hashes";

/** What a refusal says, which is nothing: whoever asks may be guessing. */
const refused = (): Response => jsonResponse({ error: "not_found" }, 404);

/** Whether a time in seconds is there, and over. */
const isOver = (time: unknown): boolean => typeof time === "number" && wallNow() > time;

/** Exchange an invitation for the token it stands for, once. */
async function redeem(session: Session, { invite }: Record<string, unknown>): Promise<Response> {
  const { state, env } = session;
  const entry = await readKvSession(env.SESSION_REGISTRY, state.workerId).catch(() => undefined);
  if (entry === undefined || isOutdated(entry, state.credentialsAt) || entry.revoked || isOver(entry.expires_at)) {
    return refused();
  }
  // From here on nobody waits for anything, so nobody else is served meanwhile.
  const kept = state.store.loadTunnelInviteState(state.workerId);
  const consumed = { ...(kept?.[CONSUMED] as Record<string, unknown> | undefined) };
  for (const { role, kind } of INVITATIONS) {
    const digest = entry[`${kind}_invite_hash`];
    const token = unseal(entry[`${kind}_invite_token`], String(invite));
    const isGood =
      isFor(invite, digest) &&
      isFor(token, entry[`${kind}_token_hash`]) &&
      !isOver(entry[`${kind}_invite_expires_at`]) &&
      consumed[role] !== digest;
    if (isGood && !state.deleted) {
      consumed[role] = digest;
      // Not into the registry: a revocation may be there since it was read.
      state.store.saveTunnelInviteState(state.workerId, { ...kept, [CONSUMED]: consumed });
      return jsonResponse({ page: guestPage(role, entry), role, token });
    }
  }
  return refused();
}

/** Forget the tunnel's tokens: the Worker is about to write others, or none. */
async function changeCredentials(session: Session, { credentials_at: at }: Record<string, unknown>): Promise<Response> {
  const { state } = session;
  if (typeof at !== "number" || state.deleted) {
    return refused();
  }
  state.credentialsAt = Math.max(state.credentialsAt, at);
  state.store.saveTunnelInviteState(state.workerId, {
    ...state.store.loadTunnelInviteState(state.workerId),
    [CREDENTIALS_AT]: state.credentialsAt,
  });
  session.entry.forgetTokens();
  await endWithoutRight(session);
  // What is being written may have the old ones in it, and would come after.
  await session.registryWritten();
  // The Worker writes the entry as it has read it, and that may say what is not so any more.
  state.wakeAt(wallNow() + KV_REFRESH_S);
  return jsonResponse({ ok: true });
}

/**
 * Learn what a login is that is about to have this id.
 *
 * Of another tenant's that had it nothing is left, nor of one that was deleted.
 * Nothing else has an id used again that was.
 */
async function login(session: Session, entry: Record<string, unknown>): Promise<Response> {
  const { state } = session;
  if (state.deleted || !state.described || isOfAnother(entry, state.meta)) {
    if (state.deleted || state.described) {
      state.forget();
      session.entry.forgetTokens();
      session.sendAway();
    }
    state.describe({ meta: entry });
    state.learn(state.meta);
  }
  // What is being written may be about the last one, and would come after.
  await session.registryWritten();
  return jsonResponse({ ok: true });
}

/** End the session, if there is one: the registry lists it, or something of it was put away here. */
async function end(session: Session, { listed }: Record<string, unknown>): Promise<Response> {
  const { state } = session;
  const kept = !state.deleted && state.store.loadSession(state.workerId) !== undefined;
  if (!(listed || kept)) {
    return refused();
  }
  await session.delete();
  return jsonResponse({ ok: true });
}

const ACTIONS: Readonly<
  Record<InternalAction, (session: Session, said: Record<string, unknown>) => Promise<Response>>
> = { redeem, credentials: changeCredentials, login, end };

/** Answer the Worker, and nobody else. */
export async function handleInternalRequest(session: Session, request: Request, path: string): Promise<Response> {
  const asked = internalRequest(path);
  const provenance = request.headers.get(INVITE_REDEEM_HEADER) ?? undefined;
  if (asked === undefined || !inviteRedemptionAllowed(provenance, asked.sessionId, session.state.workerId)) {
    return refused();
  }
  return await ACTIONS[asked.action](session, JSON.parse((await readText(request)) as string));
}
