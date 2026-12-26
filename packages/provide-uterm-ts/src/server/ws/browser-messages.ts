//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a browser asks of the session it is in.
 *
 * Port of `handle_browser_message` of the Python module
 * `provide.uterm.server.bridge.routes.browser_handlers`.
 */

import { makeHeartbeatAckFrame, makePongFrame } from "../../frames/index.ts";
import { TUNNEL_NOT_STEPPED } from "../../hub/index.ts";
import { pyStr } from "../../pycompat/index.ts";
import { typeFromBrowser } from "../browser-input.ts";
import { SESSION_HUB_DASHBOARD_LEASE_S, type SessionHub } from "../session-hub.ts";
import type { BrowserPeer } from "./browser-peer.ts";

/** A browser in a session, and what its connection remembers. */
export interface BrowserSession {
  readonly hub: SessionHub;
  readonly workerId: string;
  readonly peer: BrowserPeer;
  /**
   * Whether this connection took the worker over and has not given it back.
   *
   * Not whether it holds it now, which is the hub's to say: when it ends, a
   * worker that was paused for it may have to be let go although the lease has
   * run out since.
   */
  tookOver: boolean;
}

/** An order to the worker on behalf of whoever sits at a dashboard. */
export function dashboardControl(hub: SessionHub, action: string, owner = "dashboard"): Record<string, unknown> {
  return { type: "control", action, owner, lease_s: 0, ts: hub.wallNow() };
}

const NO_WORKER = "No worker connected for this session.";

/** Answer one message. What nothing here knows is let go, as the reference does. */
export async function handleBrowserMessage(session: BrowserSession, message: Record<string, unknown>): Promise<void> {
  const { hub, workerId, peer } = session;
  switch (message.type) {
    case "input":
      await typeFromBrowser(session, message.data === undefined ? "" : pyStr(message.data));
      return;
    case "ping":
      await peer.tell(makePongFrame({ ts: hub.wallNow() }));
      return;
    case "heartbeat":
      await heartbeat(session);
      return;
    case "snapshot_req":
      // While somebody holds the worker only they may ask: a screen sent for
      // another would be taken for the answer to theirs.
      if ((await hub.lease.touchIfOwner(workerId, peer)) !== undefined || !(await hub.lease.stillHijacked(workerId))) {
        await hub.presence.requestSnapshot(workerId);
      }
      return;
    case "analyze_req":
      if ((await hub.lease.touchIfOwner(workerId, peer)) !== undefined) {
        await hub.presence.requestAnalysis(workerId);
      }
      return;
    case "hijack_request":
      await takeOver(session);
      return;
    case "hijack_step":
      await step(session);
      return;
    case "hijack_release":
      await giveBack(session);
      return;
    case "http_action":
    case "http_intercept_toggle":
    case "http_inspect_toggle": {
      const generation = hub.lease.captureInputOwnership(workerId, peer);
      if (generation !== undefined) {
        await hub.lease.sendOwned(workerId, message, peer, generation);
      }
      return;
    }
    default:
      return;
  }
}

async function heartbeat({ hub, workerId, peer }: BrowserSession): Promise<void> {
  const expiresAt = await hub.lease.touchIfOwner(workerId, peer);
  if (expiresAt !== undefined) {
    await peer.tell(makeHeartbeatAckFrame(hub.monoToWall(expiresAt), { ts: hub.wallNow() }));
    await hub.router.broadcastHijackState(workerId);
  }
}

/** Take the worker over, if it is free and the browser may. */
async function takeOver(session: BrowserSession): Promise<void> {
  const { hub, workerId, peer } = session;
  const state = hub.registry.get(workerId);
  if (state?.browsers.get(peer) !== "admin") {
    await peer.complain("Hijack requires admin role.");
    return;
  }
  if (state.inputMode === "open") {
    await peer.complain("Hijack not available in open input mode.");
    return;
  }
  const { workerWs } = state;
  // The worker is paused before the lease is written, so that whoever else
  // asks meanwhile still finds it free.
  if (workerWs === undefined || !(await hub.sendWorker(workerId, dashboardControl(hub, "pause")))) {
    await refuse(session, NO_WORKER);
    return;
  }
  const { ok, reason } = await hub.lease.tryAcquireWs(workerId, peer);
  if (!ok) {
    if (reason === "already_hijacked") {
      // And no resume: it would let the worker run under whoever holds it.
      hub.store.metric("hijack_conflicts_total");
    } else {
      await hub.lease.sendIfUnowned(workerId, dashboardControl(hub, "resume"));
    }
    await refuse(session, reason === "no_worker" ? NO_WORKER : "Already hijacked by another client.");
    return;
  }
  session.tookOver = true;
  await hub.lease.pauseSuccessor(workerId, workerWs);
  hub.report("hijack.acquired", workerId, {
    metadata: { hijack_type: "dashboard", lease_s: SESSION_HUB_DASHBOARD_LEASE_S },
  });
  await hub.router.broadcastHijackState(workerId);
  hub.store.metric("hijack_acquires_total");
  hub.store.notifyHijackChanged(workerId, { enabled: true, owner: "dashboard" });
  await hub.appendEvent(workerId, "hijack_acquired", { owner: "dashboard_ws" });
}

/** Say why not, and who does hold the worker. */
async function refuse({ hub, workerId, peer }: BrowserSession, why: string): Promise<void> {
  await peer.complain(why);
  await peer.tell(hub.router.hijackStateFor(workerId, peer));
}

async function step({ hub, workerId, peer }: BrowserSession): Promise<void> {
  const generation = hub.lease.captureDashboardOwnership(workerId, peer);
  if (generation === undefined) {
    return;
  }
  if (hub.registry.get(workerId)?.isTunnelWorker) {
    await peer.complain(TUNNEL_NOT_STEPPED);
    return;
  }
  if ((await hub.lease.sendOwned(workerId, dashboardControl(hub, "step"), peer, generation)) !== undefined) {
    await peer.complain(NO_WORKER);
    return;
  }
  hub.store.metric("hijack_steps_total");
  await hub.appendEvent(workerId, "hijack_step", { owner: "dashboard_ws" });
}

async function giveBack(session: BrowserSession): Promise<void> {
  const { hub, workerId, peer } = session;
  if (!(await hub.releaseDashboard(workerId, peer)).ok) {
    return;
  }
  session.tookOver = false;
  await letRun(hub, workerId);
  hub.store.metric("hijack_releases_total");
  await hub.appendEvent(workerId, "hijack_released", { owner: "dashboard_ws" });
}

/** A dashboard lease is over: let the worker run, unless somebody holds it by now, and say so. */
export async function letRun(hub: SessionHub, workerId: string): Promise<void> {
  const free = !(await hub.lease.stillHijacked(workerId));
  if (free) {
    await hub.lease.sendIfUnowned(workerId, dashboardControl(hub, "resume"));
  }
  await hub.router.broadcastHijackState(workerId);
  if (free) {
    hub.store.notifyHijackChanged(workerId, { enabled: false });
  }
}
