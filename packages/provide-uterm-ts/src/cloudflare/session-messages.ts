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
import type { HijackSession } from "../hub/index.ts";
import { attachmentFields, type BrowserRole, isTunnel } from "./attachment.ts";
import { type FrameProtocolError, parseStream, type SessionFrame } from "./frame-stream.ts";
import { isResumeTokenOf, resumeTokenFor } from "./resume-token.ts";
import type { Session } from "./session.ts";
import { buildHelloFrame } from "./session-lifecycle.ts";
import { wsKey } from "./socket-registry.ts";
import { BROWSER_OWNER, isOpen, NO_STEP, tryClose } from "./wire.ts";
import { monotonicNow, type RuntimeSocket, wallAt, wallNow } from "./workerd.ts";

/** The roles, from the one that may do least. */
const ROLES: readonly string[] = ["viewer", "operator", "admin"] satisfies BrowserRole[];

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
    if (!isOpen(socket)) {
      // Closed here, while what it had sent was on its way.
      return;
    }
    if (from === "browser") {
      await handleBrowserFrame(session, socket, frame);
    } else {
      handleWorkerFrame(session, socket, frame);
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

function handleWorkerFrame(session: Session, socket: RuntimeSocket, frame: SessionFrame): void {
  switch (frame.type) {
    case "snapshot": {
      const screen = session.questions.take(frame);
      if (screen !== undefined) {
        session.publish(screen);
      }
      return;
    }
    case "analysis":
      session.state.analysis = String(frame.formatted) || session.state.analysis;
      break;
    case "worker_hello":
      if (!greet(session, socket, frame)) {
        // It was hung up on.
        return;
      }
      break;
  }
  session.publish(frame);
}

/** Agree on a version with a worker, and take its mode over. @returns Whether there is one, or it is hung up on. */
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
      session.turns.activity(socket);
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
        session.questions.screen();
      }
      break;
    case "analyze_req":
      if (session.holdsHijack(socket)) {
        session.questions.analysis();
      }
      break;
    case "presence_update":
      await session.learnEntry();
      if (session.meets(socket)) {
        if (frame.typing === true) session.turns.activity(socket);
        const { keys, queued_keys, is_owner, ...shown } = frame;
        session.broadcast({ ...shown, user_id: wsKey(socket) }, (other) => other !== socket && session.meets(other));
      }
      break;
    case "queued_input":
      await session.learnEntry();
      session.turns.handle(socket, frame);
      break;
    case "control_request":
      await askDriver(session, socket, frame);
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
    const active = session.leaseOf(socket);
    if (active === undefined) {
      return { refusal: "not_owner" };
    }
    if (asked === "hijack_step") {
      if (isTunnel(session.worker)) {
        return { refusal: NO_STEP };
      }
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
  if (!session.online) {
    return { refusal: "no_worker" };
  }
  const lease = await holdWorker(session, session.ownerOf(socket));
  if (typeof lease === "string") {
    return { refusal: lease };
  }
  session.setHijackOwner(socket, lease.hijackId);
  return { changed: true };
}

/**
 * Take the hijack, or take it again, and have the worker wait.
 *
 * The lease is put away first: a worker that waits for somebody of whom
 * nothing is known would wait for ever.
 *
 * @returns The lease, or why there is none.
 */
async function holdWorker(session: Session, owner: string): Promise<HijackSession | "already_hijacked" | "no_worker"> {
  const { state, config } = session;
  const { ok, session: lease, isRenewal } = state.hijack.acquire(owner, config.hijack_lease_s);
  if (!ok) {
    return "already_hijacked";
  }
  const held = lease as HijackSession;
  state.persistLease(held);
  if (!isRenewal && !(await session.controlWorker("pause", owner, config.hijack_lease_s))) {
    state.hijack.release(held.hijackId);
    state.clearLease();
    return "no_worker";
  }
  return held;
}

/**
 * Extend the lease of the browser that drives, which says every few seconds
 * that it is still there.
 */
async function keepHijack(session: Session, socket: RuntimeSocket): Promise<void> {
  const expiresAt = await session.exclusive(async () => {
    const active = session.leaseOf(socket);
    if (active === undefined) {
      return undefined;
    }
    session.state.hijack.heartbeat(active.hijackId, session.config.hijack_lease_s);
    session.state.persistLease(active);
    return active.leaseExpiresAt;
  });
  if (expiresAt !== undefined) {
    session.send(socket, { ...makeHeartbeatAckFrame(wallAt(expiresAt)) });
    await session.broadcastHijackState();
  }
}

/** Ask whoever drives to hand over. */
async function askDriver(session: Session, socket: RuntimeSocket, frame: SessionFrame): Promise<void> {
  await session.learnEntry();
  if (!session.meets(socket)) {
    return;
  }
  if (session.state.hijack.session === undefined) {
    session.turns.handle(socket, frame);
    return;
  }
  const driver = session.browsers.find((other) => session.holdsHijack(other));
  if (driver !== undefined && driver !== socket) {
    session.send(driver, { type: "control_request" });
  }
}

/** The lesser of two roles, and the least for one that there is not. */
function lesserRole(first: string, second: BrowserRole): BrowserRole {
  return (ROLES[Math.min(ROLES.indexOf(first), ROLES.indexOf(second))] ?? "viewer") as BrowserRole;
}

/**
 * Let a browser go on where an earlier connection of its own left off.
 *
 * The token is good once, only for this session, and only for whom it was given
 * to. It gives back no more than the browser may do now, and the hijack only if nobody took it in between. A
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
    const { visitor } = attachmentFields(socket);
    if (!isResumeTokenOf(token, visitor)) {
      store.revokeResumeToken(token);
      return undefined;
    }
    const role = lesserRole(record.role, session.roleOf(socket));
    const owner = `${BROWSER_OWNER}${token}`;
    const wasDriver = record.was_hijack_owner || session.state.hijack.session?.owner === owner;
    const mayDrive = wasDriver && role === "admin" && session.state.inputMode !== "open";
    const lease = mayDrive ? await holdWorker(session, owner) : undefined;
    if (typeof lease === "string") {
      // The token is good for another try.
      return undefined;
    }

    store.revokeResumeToken(token);
    const id = wsKey(socket);
    const fresh = resumeTokenFor(visitor);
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
  await session.learnEntry();
  session.send(socket, helloAgain(session, resumed.role, resumed.token, session.meets(socket)));
  session.send(socket, { ...session.hijackState(socket) });
}

/** What a browser is told that came back. */
function helloAgain(
  session: Session,
  role: BrowserRole,
  resumeToken: string,
  presence: boolean,
): Record<string, unknown> {
  const hello = buildHelloFrame({
    workerId: session.state.workerId,
    browserRole: role,
    inputMode: session.state.inputMode,
    presence,
    workerOnline: session.online,
    resumeEnabled: true,
    resumeToken,
    now: wallNow(),
  });
  return { ...hello, resumed: true };
}
