//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session does with a frame that a browser or its worker sent.
 *
 * Port of `provide.uterm.cloudflare.api.ws_routes`.
 *
 * Who may type and who holds the hijack is looked up when a frame arrives and
 * not remembered from an earlier one, and a refusal is an `error` frame to the
 * browser that asked and to nobody else.
 */

import { MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, negotiateProtocolVersion } from "../bridge/contracts.ts";
import { makeHeartbeatAckFrame } from "../frames/builders.ts";
import type { BrowserRole } from "./attachment.ts";
import { type FrameProtocolError, parseStream, type SessionFrame } from "./frame-stream.ts";
import { BROWSER_OWNER, RESUME_TOKEN_BYTES, type Session, tryClose } from "./session.ts";
import { buildHelloFrame } from "./session-lifecycle.ts";
import { randomId } from "./session-state.ts";
import { wsKey } from "./socket-registry.ts";
import { monotonicNow, type RuntimeSocket, wallAt, wallNow } from "./workerd.ts";

/** The roles, by what each may do. */
const ROLE_RANK: Readonly<Record<string, number>> = { viewer: 0, operator: 1, admin: 2 };

/**
 * Take one message off a socket.
 *
 * @param from Whose socket it is. What is not in a frame is output from a
 *   worker and input from a browser.
 */
export async function handleMessage(
  session: Session,
  socket: RuntimeSocket,
  raw: string,
  from: "worker" | "browser",
): Promise<void> {
  let frames: SessionFrame[];
  try {
    frames = parseStream(raw, from === "worker" ? "term" : "input", session.config.limits, wallNow());
  } catch (error) {
    const refusal = { type: "error", message: (error as FrameProtocolError).message };
    if (from === "worker") {
      session.sendWorker(refusal);
    } else {
      session.send(socket, refusal);
    }
    return;
  }
  for (const frame of frames) {
    if (from === "browser") {
      await handleBrowserFrame(session, socket, frame);
    } else if (!handleWorkerFrame(session, socket, frame)) {
      return;
    }
  }
}

/** Tell a browser, and only that one, why something was not done. */
function refuse(session: Session, socket: RuntimeSocket, message: string): void {
  session.send(socket, { type: "error", message });
}

// ---------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------

/** @returns Whether the worker is still one to listen to. */
function handleWorkerFrame(session: Session, socket: RuntimeSocket, frame: SessionFrame): boolean {
  switch (frame.type) {
    case "snapshot":
      session.state.snapshot = { type: "snapshot", screen: frame.screen, ts: frame.ts };
      break;
    case "analysis":
      session.state.analysis = String(frame.formatted) || session.state.analysis;
      break;
    case "worker_hello":
      if (!greet(session, socket, frame)) {
        return false;
      }
      break;
  }
  session.publish(frame);
  return true;
}

/** Agree on a version with a worker, and take its mode over. */
function greet(session: Session, socket: RuntimeSocket, frame: SessionFrame): boolean {
  const range = (frame.protocol ?? {}) as { min?: number; max?: number };
  const legacy = Math.max(1, Number(frame.protocol_version ?? 1));
  const block = frame.protocol !== undefined;
  const min = block ? (range.min ?? MIN_PROTOCOL_VERSION) : legacy;
  const max = block ? (range.max ?? MAX_PROTOCOL_VERSION) : legacy;
  if (negotiateProtocolVersion(min, max) === undefined) {
    session.publish({
      type: "error",
      reason: "protocol_mismatch",
      client_min: min,
      client_max: max,
      server_min: MIN_PROTOCOL_VERSION,
      server_max: MAX_PROTOCOL_VERSION,
    });
    tryClose(socket, 1002, "protocol_mismatch");
    return false;
  }
  // Somebody holds the keyboard, so it cannot become everybody's.
  if (frame.mode === "hijack" || (frame.mode === "open" && session.state.hijack.session === undefined)) {
    session.state.inputMode = frame.mode;
  }
  return true;
}

// ---------------------------------------------------------------------------
// A browser
// ---------------------------------------------------------------------------

async function handleBrowserFrame(session: Session, socket: RuntimeSocket, frame: SessionFrame): Promise<void> {
  if (!session.allows(socket, frame.type === "input" ? "input" : "control")) {
    refuse(session, socket, "rate_limited");
    return;
  }
  switch (frame.type) {
    case "input":
      await type(session, socket, String(frame.data));
      break;
    case "resume":
      await resume(session, socket, String(frame.token));
      break;
    case "hijack_request":
    case "hijack_step":
    case "hijack_release":
      await controlHijack(session, socket, frame.type);
      break;
    case "heartbeat":
      await keepHijack(session, socket);
      break;
    case "snapshot_req":
      // During a hijack only the one who drives: a screen in between would
      // answer the prompt they are waiting for.
      if (session.state.hijack.session === undefined || session.holdsHijack(socket)) {
        session.requestSnapshot();
      }
      break;
    case "presence_update":
    case "queued_input":
      if (session.entry.presence) {
        session.broadcast(frame, socket);
      }
      break;
    case "control_request":
      askDriver(session, socket, frame);
      break;
    case "http_action":
    case "http_intercept_toggle":
    case "http_inspect_toggle":
      // A request that was intercepted waits for this: whoever answers drives
      // the session as much as whoever types.
      await drive(session, socket, async () => session.sendWorker(frame));
      break;
    case "ping":
      session.send(socket, {
        type: "heartbeat",
        runtime_incarnation: session.state.incarnation,
        runtime_activation_seq: session.state.activationSeq,
        ts: wallNow(),
      });
      break;
    case "ack":
      session.flow.onAck(wsKey(socket), Number(frame.bytes), monotonicNow());
      session.applyFlow();
      break;
  }
}

/** Why a browser may not have the worker do something just now, or nothing if it may. */
function refusalToDrive(session: Session, socket: RuntimeSocket): string | undefined {
  if (session.state.inputMode === "open") {
    return session.roleOf(socket) === "viewer" ? "viewer_cannot_send" : undefined;
  }
  if (session.state.hijack.session === undefined) {
    return "not_hijacked";
  }
  return session.holdsHijack(socket) ? undefined : "not_owner";
}

/** Have the worker do something for a browser, if that may drive the session just now. */
async function drive(session: Session, socket: RuntimeSocket, act: () => Promise<unknown>): Promise<void> {
  const refusal = await session.exclusive(async () => {
    const reason = refusalToDrive(session, socket);
    if (reason === undefined) {
      await act();
    }
    return reason;
  });
  if (refusal !== undefined) {
    refuse(session, socket, refusal);
  }
}

/** Pass on what a browser typed. */
async function type(session: Session, socket: RuntimeSocket, data: string): Promise<void> {
  await drive(session, socket, () => session.typeIn(data));
}

/** What came of asking for the hijack, or for something of whoever holds it. */
interface HijackOutcome {
  refusal?: string;
  /** Whether everybody has to be told where the hijack stands. */
  changed?: boolean;
}

/** Take the hijack, step, or give it up. */
async function controlHijack(
  session: Session,
  socket: RuntimeSocket,
  asked: "hijack_request" | "hijack_step" | "hijack_release",
): Promise<void> {
  const { refusal, changed } = await session.exclusive(async (): Promise<HijackOutcome> => {
    if (asked === "hijack_request") {
      return await takeHijack(session, socket);
    }
    const active = session.state.hijack.session;
    if (active === undefined || !session.holdsHijack(socket)) {
      return { refusal: "not_owner" };
    }
    if (asked === "hijack_step") {
      return (await session.controlWorker("step", active.owner, 0)) ? {} : { refusal: "no_worker" };
    }
    session.setHijackOwner(socket, undefined);
    const told = await session.endHijack(active.hijackId, active.owner);
    return told ? { changed: true } : { refusal: "no_worker", changed: true };
  });
  if (refusal !== undefined) {
    refuse(session, socket, refusal);
  }
  if (changed) {
    await session.broadcastHijackState();
  }
}

/** Take the hijack for a browser, or take it again for as long. */
async function takeHijack(session: Session, socket: RuntimeSocket): Promise<HijackOutcome> {
  if (session.roleOf(socket) !== "admin") {
    return { refusal: "hijack_requires_admin" };
  }
  if (session.state.inputMode === "open") {
    return { refusal: "hijack_unavailable_in_open_mode" };
  }
  if (session.worker === undefined) {
    return { refusal: "no_worker" };
  }
  const leaseS = session.config.hijack_lease_s;
  const { session: lease, error, isRenewal } = session.state.hijack.acquire(session.ownerOf(socket), leaseS);
  if (error !== undefined || lease === undefined) {
    return { refusal: "already_hijacked" };
  }
  session.setHijackOwner(socket, lease.hijackId);
  session.state.persistLease(lease);
  if (!isRenewal && !(await session.controlWorker("pause", lease.owner, leaseS))) {
    session.setHijackOwner(socket, undefined);
    session.state.hijack.release(lease.hijackId);
    session.state.clearLease();
    return { refusal: "no_worker" };
  }
  return { changed: true };
}

/**
 * Extend the lease of the browser that drives, which says every few seconds
 * that it is still there.
 */
async function keepHijack(session: Session, socket: RuntimeSocket): Promise<void> {
  const expiresAt = await session.exclusive(async () => {
    const active = session.state.hijack.session;
    if (active === undefined || !session.holdsHijack(socket)) {
      return undefined;
    }
    session.state.hijack.heartbeat(active.hijackId, session.config.hijack_lease_s);
    session.state.persistLease(active);
    return active.leaseExpiresAt;
  });
  if (expiresAt !== undefined) {
    session.send(socket, { ...makeHeartbeatAckFrame(wallAt(expiresAt), { ts: wallNow() }) });
    await session.broadcastHijackState();
  }
}

/** Ask whoever drives to hand over. */
function askDriver(session: Session, socket: RuntimeSocket, frame: SessionFrame): void {
  if (!session.entry.presence) {
    return;
  }
  const driver = session.browsers.find((other) => session.holdsHijack(other));
  if (driver !== undefined && driver !== socket) {
    session.send(driver, frame);
  }
}

/** The lesser of two roles. */
function lesserRole(first: string, second: BrowserRole): BrowserRole {
  return (ROLE_RANK[first] ?? 0) > (ROLE_RANK[second] as number)
    ? second
    : ((first in ROLE_RANK ? first : "viewer") as BrowserRole);
}

/**
 * Let a browser go on where an earlier connection of its own left off.
 *
 * The token is good once, and only for this session. It gives back no more than
 * the browser may do now, and the hijack only if nobody took it in between. A
 * token that is not good is not answered: the browser goes on as it arrived.
 */
async function resume(session: Session, socket: RuntimeSocket, token: string): Promise<void> {
  if (!session.config.resume_enabled) {
    return;
  }
  const resumed = await session.exclusive(async () => {
    const { store, workerId } = session.state;
    const record = store.getResumeToken(token);
    if (record === undefined || record.worker_id !== workerId) {
      return undefined;
    }
    store.revokeResumeToken(token);
    const role = lesserRole(record.role, session.roleOf(socket));
    const owner = `${BROWSER_OWNER}${token}`;
    const wasDriver = record.was_hijack_owner || session.state.hijack.session?.owner === owner;
    const mayDrive = wasDriver && role === "admin" && session.state.inputMode !== "open";
    const lease = mayDrive ? await retakeHijack(session, owner) : undefined;
    if (mayDrive && lease === undefined) {
      return undefined;
    }

    const id = wsKey(socket);
    const fresh = randomId(RESUME_TOKEN_BYTES);
    store.createResumeToken(fresh, workerId, role, session.config.resume_ttl_s);
    session.registry.resumeTokens.set(id, fresh);
    if (lease !== undefined) {
      lease.owner = session.ownerOf(socket);
      session.state.persistLease(lease);
    }
    session.setHijackOwner(socket, lease?.hijackId, role);
    return { role, token: fresh, driving: lease !== undefined };
  });
  if (resumed === undefined) {
    return;
  }

  if (resumed.driving) {
    await session.broadcastHijackState();
  }
  session.send(socket, { ...helloAgain(session, socket, resumed.role, resumed.token), resumed: true });
  session.send(socket, { ...session.hijackState(socket) });
  if (session.state.snapshot !== undefined) {
    session.send(socket, session.state.snapshot);
  }
}

/** Take the hijack back in the name it was held in, if it is free or still that one's. */
async function retakeHijack(session: Session, owner: string) {
  const leaseS = session.config.hijack_lease_s;
  const { session: lease, error, isRenewal } = session.state.hijack.acquire(owner, leaseS);
  if (error !== undefined || lease === undefined) {
    return undefined;
  }
  session.state.persistLease(lease);
  if (!isRenewal && !(await session.controlWorker("pause", owner, leaseS))) {
    session.state.hijack.release(lease.hijackId);
    session.state.clearLease();
    return undefined;
  }
  return lease;
}

function helloAgain(session: Session, socket: RuntimeSocket, role: BrowserRole, token: string) {
  return buildHelloFrame({
    role: "browser",
    deleted: false,
    workerId: session.state.workerId,
    wsId: wsKey(socket),
    browserRole: role,
    workerCurrent: true,
    inputMode: session.state.inputMode,
    presence: session.entry.presence,
    workerOnline: session.worker !== undefined,
    alreadyInitialized: false,
    resumeEnabled: true,
    resumeToken: token,
    now: wallNow(),
  });
}
