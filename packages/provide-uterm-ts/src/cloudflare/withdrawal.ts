//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What is open with a right, and ends with it.
 *
 * Port of `provide.uterm.server.withdrawal` and `withdrawal_judge` as far as a
 * Worker has what they are about: a terminal, and a lease taken over HTTP. No
 * request waits here for something to happen, and no policy engine is asked.
 *
 * What somebody came with is not sent again. It is written down who they are
 * and which link they had, and they are asked the same as at the door: when the
 * links or the session change, when the link expires, and with every alarm, for
 * a change that the object could not be told of.
 */

import { attachmentFields, isOutsider } from "./attachment.ts";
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

/** Who took a lease with a link. */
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

/** Have the object woken when somebody's link expires. Whoever goes on without it was judged by that. */
export function wakeForLink({ state }: Session, visitor: Visitor | undefined): void {
  const expiresAt = visitor?.link?.expiresAt;
  if (expiresAt !== undefined && expiresAt >= wallNow()) {
    state.wakeAt(expiresAt + PAST_IT_S);
  }
}

/** Turn away whoever has lost the right to what they asked for since they were let in. */
export function requireStill(session: Session, caller: Caller): void {
  if (endOf(caller, caller.visitor, contextOf(session), wallNow()) !== undefined) {
    throw new Refusal(403, "forbidden");
  }
}

/** Write down who took a lease. */
export function rememberHolder(session: Session, hijackId: string, { visitor }: Caller): void {
  const { store, workerId } = session.state;
  const holder: Holder = { hijack_id: hijackId, visitor };
  store.saveTunnelInviteState(workerId, { ...store.loadTunnelInviteState(workerId), [LEASE_VISITOR]: holder });
  wakeForLink(session, visitor);
}

/** Who has the lease, if they took it over HTTP. */
function holderOf({ state }: Session): Holder | undefined {
  const holder = state.store.loadTunnelInviteState(state.workerId)?.[LEASE_VISITOR] as Holder | undefined;
  return holder?.hijack_id === state.hijack.session?.hijackId ? holder : undefined;
}

/** End what is open without a right to it, and be woken when the next link expires. */
export async function endWithoutRight(session: Session): Promise<void> {
  const [context, now] = [contextOf(session), wallNow()];
  const ended = session.browsers.filter((socket) => {
    const visitor = visitorOn(socket);
    const end = endOf({ role: session.roleOf(socket), outsider: isOutsider(socket) }, visitor, context, now);
    if (end === undefined) {
      wakeForLink(session, visitor);
    } else {
      tryClose(socket, end.code, end.reason);
    }
    return end !== undefined;
  });
  // Nobody who goes is told of the others.
  for (const socket of ended) {
    await session.leave(socket);
  }
  const isLeaseEnded = await session.exclusive(async () => {
    const holder = holderOf(session);
    if (holder === undefined || endOf(HOLDS, holder.visitor, contextOf(session), now) === undefined) {
      wakeForLink(session, holder?.visitor);
      return false;
    }
    await session.endHijack(holder.hijack_id, "access_withdrawn");
    return true;
  });
  if (isLeaseEnded) {
    await session.broadcastHijackState();
  }
}

/** With the alarm: ask the registry what became of the links, if anybody is there with one, and act on it. */
export async function lookAfterLinks(session: Session): Promise<void> {
  const { state, entry } = session;
  const visitors = [holderOf(session)?.visitor, ...session.browsers.map(visitorOn)];
  if (visitors.some((visitor) => visitor?.link !== undefined)) {
    await entry.refresh(state.workerId, state.credentialsAt);
    await endWithoutRight(session);
  }
}
