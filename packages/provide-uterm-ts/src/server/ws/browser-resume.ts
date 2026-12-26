//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A browser that lost its connection and comes back with its token.
 *
 * Port of `_handle_resume` of the Python module
 * `provide.uterm.server.bridge.routes.browser_handlers`. It gets back the role
 * it had, never a higher one than it has now, and the hijack if it held it and
 * nobody has taken it since. A token is good only for whom it was given to:
 * shown by anybody else it is used up. Otherwise it is only when all of that
 * worked, so that nobody spoils their own by presenting it in the wrong place.
 */

import { makeHelloFrame } from "../../frames/index.ts";
import type { BrowserRole, ResumeSession, WorkerTermState } from "../../hub/index.ts";
import { type BrowserSession, dashboardControl } from "./browser-messages.ts";

/** What the roles are worth, compared with each other. */
const RANK: Readonly<Record<BrowserRole, number>> = { viewer: 0, operator: 1, admin: 2 };

/** Whether an attempt to have the hijack back worked, and if not, whether somebody else is why. */
interface Reclaim {
  ok: boolean;
  competing: boolean;
}

/** What a browser is told of its session when it joins, and again when it resumes. */
export function sessionHello(
  { hub, workerId, peer }: BrowserSession,
  role: BrowserRole,
  resumeToken: string,
): Record<string, unknown> {
  // There, because this browser is in it.
  const state = hub.registry.get(workerId) as WorkerTermState;
  return makeHelloFrame({
    worker_id: workerId,
    can_hijack: role === "admin",
    hijacked: hub.store.isHijacked(state),
    hijacked_by_me: hub.store.isDashboardHijackActive(state) && state.hijackOwner === peer,
    worker_online: state.workerWs !== undefined,
    input_mode: state.inputMode,
    role,
    hijack_control: "ws",
    hijack_step_supported: true,
    capabilities: { hijack_control: "ws", hijack_step_supported: true },
    resume_supported: true,
    resume_token: resumeToken,
  });
}

/** Take `message.token`, and answer with a second hello if it was good. Otherwise nothing is said. */
export async function resumeBrowser(session: BrowserSession, message: Record<string, unknown>): Promise<void> {
  const { hub, workerId, peer } = session;
  const { token } = message;
  const refused = (reason: string): void => {
    hub.logger.warn({ worker_id: workerId, reason }, "ws_browser_resume_failed");
  };
  if (typeof token !== "string" || token === "") {
    refused("token_malformed");
    return;
  }
  // Whether the connection that had it held the hijack is written when that
  // connection ends, which may be only now.
  if (!(await hub.resume.ready(token, peer))) {
    hub.logger.warn({ worker_id: workerId }, "ws_browser_resume_detach_wait_timeout");
  }
  const kept = await hub.resume.store.get(token);
  if (kept !== undefined && kept.holder !== peer.holder) {
    await hub.resume.store.revoke(token);
    refused("another_holder");
    return;
  }
  const state = hub.registry.get(workerId);
  const role = state?.browsers.get(peer);
  if (kept?.workerId !== workerId || role === undefined) {
    refused("token_invalid");
    return;
  }
  if (!hub.mayResume(kept)) {
    refused("callback_rejected");
    return;
  }

  const newRole = RANK[kept.role] <= RANK[role] ? kept.role : role;
  const wantsHijack = kept.wasHijackOwner && newRole === "admin";
  const reclaim = wantsHijack ? await reclaimHijack(session) : { ok: false, competing: false };
  if (wantsHijack) {
    session.tookOver = reclaim.ok;
    const roleAlone = state?.inputMode === "open" || (reclaim.competing && hub.allowStaleOwnerRoleResume);
    if (!reclaim.ok && !roleAlone) {
      refused(reclaim.competing ? "competing_owner" : "reclaim_failed");
      return;
    }
  }

  const newToken = await exchange(session, kept, newRole, reclaim);
  if (newToken === undefined) {
    refused("token_invalid");
    return;
  }
  state?.browsers.set(peer, newRole);
  hub.resume.bind(peer, newToken);
  await peer.tell({ ...sessionHello(session, newRole, newToken), resumed: true });
  await peer.tell(hub.router.hijackStateFor(workerId, peer));
  if (reclaim.ok) {
    await hub.router.broadcastHijackState(workerId);
    hub.store.notifyHijackChanged(workerId, { enabled: true, owner: "dashboard" });
    await hub.appendEvent(workerId, "hijack_acquired", { owner: "dashboard_resume" });
  }
  hub.logger.info({ worker_id: workerId, role: newRole, hijack: reclaim.ok }, "ws_browser_resumed");
}

/**
 * Use the old token up for a new one.
 *
 * The new one is made first, so that failing to make it costs nothing. Two may
 * get as far as this with one token, and only one of them uses it up.
 */
async function exchange(
  session: BrowserSession,
  kept: ResumeSession,
  role: BrowserRole,
  reclaim: Reclaim,
): Promise<string | undefined> {
  const { store } = session.hub.resume;
  let newToken: string | undefined;
  let done = false;
  try {
    newToken = await store.create(session.workerId, role, kept.holder);
    done = (await store.consume(kept.token)) !== undefined;
    return done ? newToken : undefined;
  } finally {
    if (!done) {
      if (newToken !== undefined) {
        // What failed before this is what is to be told.
        await store.revoke(newToken).catch(() => undefined);
      }
      if (reclaim.ok) {
        await undoReclaim(session);
      }
    }
  }
}

/** Take the hijack back and pause the worker again, or leave everything as it was. */
async function reclaimHijack(session: BrowserSession): Promise<Reclaim> {
  const { hub, workerId, peer } = session;
  const reclaim = hub.lease.tryReclaimWs(workerId, peer);
  if (!reclaim.ok) {
    return reclaim;
  }
  const generation = hub.lease.captureDashboardOwnership(workerId, peer) as number;
  if ((await hub.lease.sendOwned(workerId, dashboardControl(hub, "pause"), peer, generation)) !== undefined) {
    await undoReclaim(session);
    return { ok: false, competing: false };
  }
  return reclaim;
}

async function undoReclaim(session: BrowserSession): Promise<void> {
  const { hub, workerId, peer } = session;
  session.tookOver = false;
  const { ok, restActive } = await hub.releaseDashboard(workerId, peer);
  if (!ok) {
    return;
  }
  if (!restActive) {
    await hub.lease.sendIfUnowned(workerId, dashboardControl(hub, "resume", "resume-rollback"));
  }
  await hub.router.broadcastHijackState(workerId);
}
