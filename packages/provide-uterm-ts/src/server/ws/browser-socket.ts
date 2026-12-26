//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A browser in a session: `/ws/browser/{worker_id}/term`.
 *
 * Port of `_ws_browser_term` of the Python module
 * `provide.uterm.server.bridge.routes.websockets_impl` and of
 * `websockets_browser`.
 */

import { MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, PREFERRED_PROTOCOL_VERSION } from "../../bridge/contracts.ts";
import { ControlFrameDecoder, ControlFrameProtocolError, encodeControlFrame } from "../../control-channel/index.ts";
import {
  BacklogTooLongError,
  type BrowserRegistration,
  type BrowserRole,
  ConnectionQuotaError,
} from "../../hub/index.ts";
import { TokenBucket } from "../../ratelimit/index.ts";
import type { ServerPrincipal } from "../../serverauth/index.ts";
import type { SessionHub } from "../session-hub.ts";
import { type BrowserSession, dashboardControl, handleBrowserMessage, letRun } from "./browser-messages.ts";
import { type BrowserConnection, BrowserOutbox, SessionPace } from "./browser-outbox.ts";
import { BrowserPeer } from "./browser-peer.ts";
import { resumeBrowser, sessionHello } from "./browser-resume.ts";
import { MAX_WS_MESSAGE_BYTES, type SocketConnection, WS_IDLE_TIMEOUT_S } from "./connection.ts";
import { watchLeases } from "./housekeeping.ts";

/** Control messages one connection may send per second, apart from what it types. */
export const BROWSER_CONTROL_RATE = 10;

/** Asked before a message is handled here. True when it was dealt with. */
export type BrowserMessageHook = (session: BrowserSession, message: Record<string, unknown>) => Promise<boolean>;

/** Told of a browser that joins, in the role it has there. */
export type BrowserJoinHook = (session: BrowserSession, role: BrowserRole) => Promise<void>;

/** Told of a browser that leaves. */
export type BrowserLeaveHook = (session: BrowserSession) => Promise<void>;

/** The messages that say somebody is using the session. */
const ACTIVITY: ReadonlySet<unknown> = new Set(["input", "hijack_request", "hijack_release"]);

/** Why a browser that was let in may not stay after all. */
export interface Dismissal {
  code: number;
  reason: string;
}

/**
 * Have a browser in a session for as long as it stays connected.
 *
 * @param dismissed Asked once the hub knows the browser. What was decided
 *   before may have been taken back while it was being let in, and whoever took
 *   it back could not find it to say so.
 */
export async function serveBrowser(
  hub: SessionHub,
  workerId: string,
  connection: SocketConnection,
  principal: ServerPrincipal,
  role: BrowserRole,
  dismissed: () => Dismissal | undefined,
  clientAddress?: string,
  onlyWatches = false,
): Promise<void> {
  const pace = hub.browserPaces.get(workerId) ?? new SessionPace();
  hub.browserPaces.set(workerId, pace);
  const outbox: BrowserOutbox = new BrowserOutbox(connection, pace, {
    idleS: WS_IDLE_TIMEOUT_S,
    lastScreen: async () => {
      const screen = await hub.getLastSnapshot(workerId, peer);
      return screen === undefined ? undefined : encodeControlFrame(screen);
    },
    askForScreen: () => hub.presence.requestSnapshot(workerId),
    logger: hub.logger,
  });
  const peer = new BrowserPeer(outbox, principal, clientAddress, onlyWatches);
  try {
    await visit({ hub, workerId, peer, tookOver: false }, outbox, role, dismissed);
  } finally {
    await outbox.stop();
    if (pace.outboxes.size === 0 && hub.browserPaces.get(workerId) === pace) {
      hub.browserPaces.delete(workerId);
    }
  }
}

/** Let a browser in, greet it, and take what it sends. */
async function visit(
  session: BrowserSession,
  connection: BrowserConnection,
  role: BrowserRole,
  dismissed: () => Dismissal | undefined,
): Promise<void> {
  const { hub, workerId, peer } = session;
  let joined: BrowserRegistration;
  try {
    joined = await hub.connections.registerBrowser(workerId, peer, role, { deferBroadcast: true });
  } catch (error) {
    await hub.resume.release(peer, false);
    if (!(error instanceof ConnectionQuotaError)) {
      throw error;
    }
    connection.close(1008, error.message);
    return;
  }
  hub.report("session.registered", workerId, { role, metadata: { session_type: "browser" } });
  const stopWatching = watchLeases(hub, workerId);
  try {
    const dismissal = dismissed();
    if (dismissal !== undefined) {
      connection.close(dismissal.code, dismissal.reason);
      return;
    }
    hub.store.touchActivity(workerId);
    // Present, because the hub always has somewhere to keep them.
    const hello = sessionHello(session, role, joined.resumeToken as string);
    await peer.tell({
      ...hello,
      ...(peer.onlyWatches ? {} : hub.offers),
      protocol_version: PREFERRED_PROTOCOL_VERSION,
      protocol: {
        selected: PREFERRED_PROTOCOL_VERSION,
        server_min: MIN_PROTOCOL_VERSION,
        server_max: MAX_PROTOCOL_VERSION,
      },
    });
    await peer.tell(hub.router.hijackStateFor(workerId, peer));
    for (const hook of hub.browserJoinHooks) {
      await hook(session, role);
    }
    if (joined.initialSnapshot === undefined) {
      await hub.presence.requestSnapshot(workerId);
    } else {
      await peer.tell(joined.initialSnapshot);
    }
    try {
      await hub.connections.activateBrowserBroadcasts(workerId, peer);
    } catch (error) {
      if (!(error instanceof BacklogTooLongError)) {
        throw error;
      }
      connection.close(error.code, error.message);
      return;
    }
    await hub.approvalFlow.show(workerId, peer, role);
    await converse(session, connection);
  } finally {
    stopWatching();
    await browserGone(session);
  }
}

/** Take what the browser sends until it leaves. */
async function converse(session: BrowserSession, connection: BrowserConnection): Promise<void> {
  const { hub, workerId } = session;
  const decoder = new ControlFrameDecoder({ maxControlPayloadBytes: MAX_WS_MESSAGE_BYTES });
  const typing = new TokenBucket(hub.browserRate, { now: () => hub.monotonic() });
  const asking = new TokenBucket(BROWSER_CONTROL_RATE, { now: () => hub.monotonic() });
  for (let raw = await connection.receive(WS_IDLE_TIMEOUT_S); raw !== undefined; ) {
    try {
      for (const chunk of decoder.feed(raw)) {
        await dispatch(session, chunk.kind === "data" ? { type: "input", data: chunk.data } : chunk.control, {
          typing,
          asking,
        });
      }
    } catch (error) {
      if (!(error instanceof ControlFrameProtocolError)) {
        throw error;
      }
      hub.logger.warn({ worker_id: workerId, error: error.message }, "ws_browser_bad_stream");
      connection.close(1003, error.message);
      return;
    }
    raw = await connection.receive(WS_IDLE_TIMEOUT_S);
  }
}

async function dispatch(
  session: BrowserSession,
  message: Record<string, unknown>,
  budgets: { typing: TokenBucket; asking: TokenBucket },
): Promise<void> {
  const { hub, workerId, peer } = session;
  const { type } = message;
  if (!(type === "input" ? budgets.typing : budgets.asking).allow()) {
    hub.store.metric(type === "input" ? "ws_browser_rate_limited_total" : "ws_browser_control_rate_limited_total");
    await peer.complain("rate_limited");
    return;
  }
  if (type === "resume") {
    await resumeBrowser(session, message);
    return;
  }
  if (type === "fanout_send" && !(await mayFanOut(session, message))) {
    return;
  }
  for (const hook of hub.browserMessageHooks) {
    if (await hook(session, message)) {
      return;
    }
  }
  if (ACTIVITY.has(type)) {
    hub.store.touchActivity(workerId);
  }
  await handleBrowserMessage(session, message);
}

/** Whether a fan-out command may go on to whatever sends them. */
async function mayFanOut({ hub, peer }: BrowserSession, { group_id = "", data = "" }: Record<string, unknown>) {
  // A gateway's pass is good for the session it names, not for a group.
  if (peer.principal.gateway !== undefined || !(await hub.authorization.isAdmin(peer.principal))) {
    await peer.complain("global admin role required");
    return false;
  }
  for (const [field, value] of Object.entries({ group_id, data })) {
    if (typeof value !== "string") {
      await peer.complain(`${field} must be a string`);
      return false;
    }
  }
  return true;
}

/** The connection is over: what it held is given back, and its token says that it held it. */
async function browserGone(session: BrowserSession): Promise<void> {
  const { hub, workerId, peer, tookOver } = session;
  hub.store.metric("ws_disconnect_total");
  hub.store.metric("ws_disconnect_browser_total");
  hub.store.touchActivity(workerId);
  const { wasOwner, resumeWithoutOwner } = hub.connections.cleanupBrowserDisconnect(workerId, peer, tookOver);
  hub.report("session.disconnected", workerId, { metadata: { session_type: "browser" } });
  for (const hook of hub.browserLeaveHooks) {
    await hook(session);
  }
  hub.heldInput.free(peer);
  hub.store.dropBuffer(peer);
  hub.keystrokes.forget(peer);
  await hub.resume.release(peer, wasOwner || tookOver);
  if (wasOwner) {
    await letRun(hub, workerId);
    await hub.appendEvent(workerId, "hijack_released", { owner: "dashboard_ws_disconnect" });
  } else if (resumeWithoutOwner) {
    await hub.lease.sendIfUnowned(workerId, dashboardControl(hub, "resume"));
  }
  hub.browserLeft(workerId);
  await hub.pruneIfIdle(workerId);
}
