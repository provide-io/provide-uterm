//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What is open with a right, and ends with it.
 *
 * Port of `provide.uterm.server.withdrawal` and `withdrawal_judge` as far as a
 * Worker has what they are about: a terminal, a lease taken over HTTP, and the
 * socket of a tunnel's agent. No request waits here for something to happen, and
 * no policy engine is asked.
 *
 * What somebody came with is not sent again. It is written down who they are
 * and which link they had, and they are asked the same as at the door: when the
 * links or the session change, when the link or their sign-in ends, and with
 * every alarm, for a change that the object could not be told of.
 */

import { attachmentFields, isOutsider } from "./attachment.ts";
import { isSamePerson, type Principal } from "./jwt.ts";
import type { Session } from "./session.ts";
import { type Caller, mayRead, Refusal, rightsOf } from "./session-access.ts";
import { isLinkGood, type SessionAuthContext, sessionAuthContext, type Visitor } from "./session-auth.ts";
import { tryClose } from "./wire.ts";
import { type RuntimeSocket, wallNow } from "./workerd.ts";

/** How a socket is closed whose right is gone. */
export interface End {
  readonly code: number;
  readonly reason: string;
}

/** The link that opened this is good no more, and nothing is gained by connecting again. As HTTP's 410. */
export const LINK_ENDED: End = { code: 4410, reason: "viewer access revoked" };

/** They may do less than what this was opened for. To connect again gives them what is left. As HTTP's 403. */
export const CHANGED: End = { code: 4403, reason: "your access to this session has changed" };

/** The sign-in is over that this was opened with. Come back, and sign in anew. As HTTP's 401. */
export const SIGNED_OUT: End = { code: 4401, reason: "your sign-in has ended" };

/** The token that a worker runs its tunnel with was taken back. */
export const TUNNEL_ENDED: End = { code: 4410, reason: "the token of this tunnel is no longer valid" };

/** The roles, from the one that may do least. */
const ROLES: readonly string[] = ["viewer", "operator", "admin"];

/**
 * A link is good up to the moment that it says, so it is over right after it.
 *
 * An alarm is set to a whole millisecond, the one before: this leads past it.
 */
const PAST_IT_S = 0.0015;

/** Where a session's object keeps who took the lease. */
const LEASE_VISITOR = "_lease_visitor";

/** Who took a lease. */
interface Holder {
  hijack_id: string;
  visitor: Visitor;
}

/** What somebody was let in as. */
type Admitted = Pick<Caller, "role" | "outsider">;

/** What a lease is held as. */
const HOLDS: Admitted = { role: "admin", outsider: false };

/** What a decision about somebody who is there is made from. */
const contextOf = ({ state, entry, config }: Session): SessionAuthContext =>
  sessionAuthContext(state.workerId, config, entry, state.meta);

/** How something ends that somebody has open, if it does. Of somebody who is not known nothing is left. */
export function endOf(
  was: Admitted,
  visitor: Visitor | undefined,
  context: SessionAuthContext,
  now: number,
): End | undefined {
  if (visitor === undefined) {
    return CHANGED;
  }
  if ((visitor.principal?.signedInUntil ?? Number.POSITIVE_INFINITY) <= now) {
    // Also with a link that is still good: there may be a new sign-in, and only whoever comes back can say so.
    return SIGNED_OUT;
  }
  const caller = rightsOf(visitor, context, now);
  if (!caller.there || !mayRead(caller, context)) {
    return visitor.link === undefined || isLinkGood(visitor.link, context, now) ? CHANGED : LINK_ENDED;
  }
  const less = ROLES.indexOf(caller.role) < ROLES.indexOf(was.role) || (caller.outsider && !was.outsider);
  return less ? CHANGED : undefined;
}

/** Who opened a socket, unless it is from before that was written down. */
function visitorOn(socket: RuntimeSocket): Visitor | undefined {
  const { visitor: written } = attachmentFields(socket);
  return written === undefined ? undefined : (JSON.parse(written) as Visitor);
}

/** Have the object woken when somebody's sign-in ends, or their link. Whoever goes on without that was judged by it. */
export function wakeFor({ state }: Session, { principal, link }: Visitor): void {
  if (principal?.signedInUntil !== undefined) {
    state.wakeAt(principal.signedInUntil);
  }
  const expiresAt = link?.expiresAt;
  if (expiresAt !== undefined && expiresAt >= wallNow()) {
    state.wakeAt(expiresAt + PAST_IT_S);
  }
}

/** Turn away whoever has lost the right to what they asked for since they were let in. */
export function requireStill(session: Session, caller: Caller): void {
  const end = endOf(caller, caller.visitor, contextOf(session), wallNow());
  if (end !== undefined) {
    throw end === SIGNED_OUT ? new Refusal(401, "authentication required") : new Refusal(403, "forbidden");
  }
}

/** Write down who took a lease. */
export function rememberHolder(session: Session, hijackId: string, { visitor }: Caller): void {
  const { store, workerId } = session.state;
  const holder: Holder = { hijack_id: hijackId, visitor };
  store.saveTunnelInviteState(workerId, { ...store.loadTunnelInviteState(workerId), [LEASE_VISITOR]: holder });
  wakeFor(session, visitor);
}

/** Who has the lease, if they took it over HTTP. */
function holderOf({ state }: Session): Holder | undefined {
  const holder = state.store.loadTunnelInviteState(state.workerId)?.[LEASE_VISITOR] as Holder | undefined;
  return holder?.hijack_id === state.hijack.session?.hijackId ? holder : undefined;
}

/** Whether somebody has signed in again since, and longer than before. */
export const isRenewal = (before: Principal | undefined, newer: Principal | undefined): boolean =>
  before !== undefined &&
  newer !== undefined &&
  isSamePerson(before, newer) &&
  (newer.signedInUntil ?? 0) > (before.signedInUntil ?? Number.POSITIVE_INFINITY);

/**
 * Have the lease last as long as the sign-in of whoever uses it, if that is a newer one of whoever took it.
 *
 * From then on they hold it with all that they came with now. Another person's
 * never does that, though they may use the lease.
 */
export function carryOver(session: Session, caller: Caller): void {
  const holder = holderOf(session);
  if (
    holder !== undefined &&
    isRenewal(holder.visitor.principal, caller.visitor.principal) &&
    // They may have lost the right while they were waiting.
    endOf(HOLDS, caller.visitor, contextOf(session), wallNow()) === undefined
  ) {
    rememberHolder(session, holder.hijack_id, caller);
  }
}

/** The worker, and whoever else came as one. */
const workersOf = ({ worker, registry }: Session): RuntimeSocket[] =>
  [worker, ...(registry.raw.values() as Iterable<RuntimeSocket>)].filter((socket) => socket !== undefined);

/**
 * Whether a worker's token was taken back.
 *
 * That it has run out ends nobody who is there: a program that is being shared
 * does not die with it. That the registry does not answer says nothing either.
 */
const isTakenBack = ({ tunnel }: Visitor, { workerTokenHash, unreadable }: Session["entry"]): boolean =>
  tunnel !== undefined && !unreadable && tunnel !== workerTokenHash;

/** End what is open without a right to it, and be woken when the next right ends. */
export async function endWithoutRight(session: Session): Promise<void> {
  const [context, now] = [contextOf(session), wallNow()];
  const ended: RuntimeSocket[] = [];
  const end = (socket: RuntimeSocket, { code, reason }: End): void => {
    tryClose(socket, code, reason);
    ended.push(socket);
  };
  for (const socket of workersOf(session)) {
    if (isTakenBack(visitorOn(socket) ?? {}, session.entry)) {
      end(socket, TUNNEL_ENDED);
    }
  }
  for (const socket of session.browsers) {
    const visitor = visitorOn(socket);
    const how = endOf({ role: session.roleOf(socket), outsider: isOutsider(socket) }, visitor, context, now);
    if (how === undefined) {
      wakeFor(session, visitor as Visitor);
    } else {
      end(socket, how);
    }
  }
  // Nobody who goes is told of the others.
  for (const socket of ended) {
    await session.leave(socket);
  }
  const isLeaseEnded = await session.exclusive(async () => {
    const holder = holderOf(session);
    if (holder === undefined) {
      return false;
    }
    if (endOf(HOLDS, holder.visitor, contextOf(session), now) === undefined) {
      wakeFor(session, holder.visitor);
      return false;
    }
    await session.endHijack(holder.hijack_id, "access_withdrawn");
    return true;
  });
  if (isLeaseEnded) {
    await session.broadcastHijackState();
  }
}

/**
 * End a lease that has run out, and let the worker go on, which waits until it is told. For whoever has the turn.
 *
 * @returns Whether there was one, which everybody is to be told then.
 */
export async function endLapsedLease(session: Session): Promise<boolean> {
  const lease = session.state.hijack.takeExpired();
  if (lease !== undefined) {
    await session.endHijack(lease.hijackId, "lease_expired");
  }
  return lease !== undefined;
}

/**
 * With the alarm: end what is open without a right to it.
 *
 * What became of the tunnel's tokens is asked of the registry, if anybody is there with one.
 */
export async function lookAfterRights(session: Session): Promise<void> {
  const { state, entry } = session;
  const visitors = [holderOf(session)?.visitor, ...[...workersOf(session), ...session.browsers].map(visitorOn)];
  if (visitors.some((visitor) => visitor?.link !== undefined || visitor?.tunnel !== undefined)) {
    await entry.refresh(state.workerId, state.credentialsAt);
  }
  await endWithoutRight(session);
}
