//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The hijack for callers without a socket: `/worker/{id}/...`.
 *
 * Port of `provide.uterm.cloudflare.api.http_routes._hijack`. All of it is for
 * admins, also those by a control link.
 *
 * What a caller calls itself is a label, and an id can be seen by others. So
 * whose hijack it is goes by who the caller has proved to be.
 */

import type { AcquireResult } from "../bridge/coordinator.ts";
import type { HijackSession } from "../hub/index.ts";
import {
  compileExpectRegex,
  extractPromptId,
  type PromptRegexError,
  type SnapshotGuards,
  snapshotMatches,
} from "../hub/rest-helpers.ts";
import { pyInt } from "../pycompat/index.ts";
import { isTunnel } from "./attachment.ts";
import { eventPage } from "./event-routes.ts";
import { jsonResponse, notFound } from "./http.ts";
import { type Bounds, intOr } from "./numbers.ts";
import type { Session } from "./session.ts";
import {
  type Caller,
  mayChange,
  Refusal,
  readPayload,
  requireAdmin,
  requireChange,
  requireDriver,
  type SessionRequest,
  textField,
} from "./session-access.ts";
import { NO_STEP } from "./wire.ts";
import { carryOver, endLapsedLease, rememberHolder, requireStill } from "./withdrawal.ts";
import { pollUntil, wallAt } from "./workerd.ts";

/** A session's route for admins, and what of the hijack it is for, if that. */
const ROUTE =
  /^\/worker\/(?<session>[^/]+)\/(?:(?<whole>input_mode|disconnect_worker|hijack\/acquire)|hijack\/(?<id>[0-9a-fA-F-]{1,64})\/(?<verb>[a-z]+))$/;

const DEFAULT_LEASE_S = 60;
const MAX_LEASE_S = 3600;

/** How long a caller may wait for a prompt, and how often the screen is looked at meanwhile. */
const PROMPT_TIMEOUT_MS = { fallback: 5000, min: 100, max: 30_000 } as const;
const PROMPT_POLL_MS = { fallback: 200, min: 50, max: 5000 } as const;

/** What a body says, by field. */
type Payload = Record<string, unknown>;

/** What a route has to go by. */
interface HijackRequest extends SessionRequest {
  payload: Payload;
  hijackId: string;
}

type HijackHandler = (asked: HijackRequest) => Promise<Payload>;

/** A number of milliseconds within what is allowed. */
function milliseconds(value: unknown, { fallback, ...bounds }: { fallback: number } & Bounds): number {
  return intOr(fallback, value, bounds);
}

/** How long a caller wants the lease. */
function leaseSeconds(payload: Payload): number {
  const seconds = pyInt("lease_s" in payload ? payload.lease_s : DEFAULT_LEASE_S);
  if (seconds === undefined) {
    throw new Refusal(400, "lease_s must be an integer");
  }
  return Math.max(1, Math.min(seconds, MAX_LEASE_S));
}

/** Turn away whoever is not the one that is known to have taken the hijack. */
function requireOwn(session: Session, { name }: Caller): void {
  const by = session.state.hijack.session?.acquiredBy ?? undefined;
  if (by !== undefined && by !== name) {
    throw new Refusal(409, "owner_mismatch");
  }
}

/**
 * Turn away whoever may not end a hijack whose id they have.
 *
 * Whoever took it may, and whoever may change the session. What a guest took
 * who did not sign in goes by its id.
 */
function requireRelease(session: Session, caller: Caller): void {
  const by = session.state.hijack.session?.acquiredBy ?? undefined;
  if (by !== undefined && by !== caller.name && !mayChange(caller)) {
    throw new Refusal(403, "not_lease_owner");
  }
}

/** The lease of a caller who may make use of it. */
function leaseOf({ session, hijackId, caller }: HijackRequest): HijackSession {
  const lease = session.state.hijack.session;
  if (lease?.hijackId !== hijackId) {
    throw new Refusal(403, "not_hijack_owner");
  }
  requireOwn(session, caller);
  carryOver(session, caller);
  return lease;
}

/** The lease that came of asking for it. */
function granted({ session, error }: AcquireResult): HijackSession {
  if (error !== undefined) {
    throw new Refusal(409, error);
  }
  return session as HijackSession;
}

/** Have the worker do something, if there is one. */
function requireWorker(told: boolean): void {
  if (!told) {
    throw new Refusal(409, "no_worker");
  }
}

/** What every answer about a hijack has in it. */
const about = ({ session }: HijackRequest, hijackId: string) => ({
  ok: true,
  worker_id: session.state.workerId,
  hijack_id: hijackId,
});

/** Take the hijack, or take it again for as long as is asked now. */
const acquire: HijackHandler = async (asked) => {
  const { session, payload, caller } = asked;
  const { state } = session;
  const owner = textField(payload, "owner") || "operator";
  const leaseS = leaseSeconds(payload);
  const { hijackId, leaseExpiresAt } = await session.exclusive(async () => {
    requireStill(session, caller);
    if (state.inputMode === "open") {
      throw new Refusal(409, "hijack_unavailable_in_open_mode");
    }
    const active = state.hijack.session;
    // Of the same name, but not known to be the same caller.
    if (active?.owner === owner && (active.acquiredBy ?? undefined) !== caller.name) {
      throw new Refusal(409, "owner_mismatch");
    }
    const result = state.hijack.acquire(owner, leaseS);
    const lease = granted(result);
    lease.acquiredBy = caller.name;
    state.persistLease(lease);
    rememberHolder(session, lease.hijackId, caller);
    // One that holds already is not told again.
    if (!result.isRenewal && !(await session.controlWorker("pause", owner, leaseS))) {
      state.hijack.release(lease.hijackId);
      state.clearLease();
      requireWorker(false);
    }
    return lease;
  });
  await session.broadcastHijackState();
  return { ...about(asked, hijackId), lease_expires_at: wallAt(leaseExpiresAt), owner };
};

/** Say that the caller is still there. A lease that has run out ends with that, and everybody has to know. */
const heartbeat: HijackHandler = async (asked) => {
  const { session, payload, caller, hijackId } = asked;
  const leaseS = leaseSeconds(payload);
  const expiresAt = await session.exclusive(async () => {
    if (await endLapsedLease(session)) {
      return undefined;
    }
    requireOwn(session, caller);
    const lease = granted(session.state.hijack.heartbeat(hijackId, leaseS));
    session.state.persistLease(lease);
    carryOver(session, caller);
    return lease.leaseExpiresAt;
  });
  await session.broadcastHijackState();
  if (expiresAt === undefined) {
    throw new Refusal(409, "not_hijacked");
  }
  return { ...about(asked, hijackId), lease_expires_at: wallAt(expiresAt) };
};

/** Give the hijack up, also when its time is over and nobody noticed yet. */
const release: HijackHandler = async (asked) => {
  const { session, caller, hijackId } = asked;
  await session.exclusive(async () => {
    requireRelease(session, caller);
    granted(session.state.hijack.release(hijackId));
    session.state.clearLease();
    await session.controlWorker("resume", "release", 0);
  });
  await session.broadcastHijackState();
  return about(asked, hijackId);
};

/** Have the worker go on by one step. */
const step: HijackHandler = async (asked) => {
  const { session, hijackId } = asked;
  const expiresAt = await session.exclusive(async () => {
    const { owner, leaseExpiresAt } = leaseOf(asked);
    if (isTunnel(session.worker)) {
      throw new Refusal(409, NO_STEP);
    }
    requireWorker(await session.controlWorker("step", owner, 0));
    return leaseExpiresAt;
  });
  return { ...about(asked, hijackId), lease_expires_at: wallAt(expiresAt) };
};

/** What a caller wants to see before anything is typed. */
function guardOf(payload: Payload): SnapshotGuards | undefined {
  const expectPromptId = textField(payload, "expect_prompt_id");
  try {
    const expectRegex = compileExpectRegex(textField(payload, "expect_regex"));
    return expectPromptId === "" && expectRegex === undefined ? undefined : { expectPromptId, expectRegex };
  } catch (error) {
    const { message, kind, maxLength } = error as PromptRegexError;
    throw new Refusal(400, message, kind === "too_long" ? { max: maxLength } : {});
  }
}

/**
 * Wait for a screen that has what is expected.
 *
 * The worker is asked for the screen as long as it does not send another.
 *
 * @returns That screen.
 */
async function promptOf(session: Session, guard: SnapshotGuards, payload: Payload): Promise<typeof screen> {
  const { state } = session;
  let screen: typeof state.snapshot;
  const isThere = (): boolean => {
    if (state.snapshot === screen) {
      session.questions.screen();
    }
    screen = state.snapshot;
    return snapshotMatches(screen, guard);
  };
  const timeoutMs = milliseconds(payload.timeout_ms, PROMPT_TIMEOUT_MS);
  if (!(await pollUntil(isThere, timeoutMs, milliseconds(payload.poll_interval_ms, PROMPT_POLL_MS)))) {
    throw new Refusal(409, "prompt_guard_not_satisfied", { current_prompt_id: extractPromptId(screen) ?? null });
  }
  return screen;
}

/** Type, once the screen is as expected. */
const send: HijackHandler = async (asked) => {
  const { session, payload, hijackId } = asked;
  const keys = textField(payload, "keys");
  const max = session.config.limits.max_input_chars;
  if (keys === "") {
    throw new Refusal(400, "keys must be non-empty");
  }
  if ([...keys].length > max) {
    throw new Refusal(400, "keys too long", { max });
  }
  const guard = guardOf(payload);
  let screen = session.state.snapshot;
  if (guard !== undefined) {
    leaseOf(asked);
    // Before anything is typed, which cannot be taken back.
    screen = await promptOf(session, guard, payload);
  }
  const expiresAt = await session.exclusive(async () => {
    const { leaseExpiresAt } = leaseOf(asked);
    requireWorker(await session.typeIn(keys));
    return leaseExpiresAt;
  });
  return {
    ...about(asked, hijackId),
    sent: keys,
    matched_prompt_id: extractPromptId(screen) ?? null,
    lease_expires_at: wallAt(expiresAt),
  };
};

/** When the lease ends, for somebody who knows its id. */
function requireId({ session, hijackId }: HijackRequest): { lease_expires_at: number } {
  const lease = session.state.hijack.session;
  if (lease?.hijackId !== hijackId) {
    throw new Refusal(404, "invalid or expired hijack session");
  }
  return { lease_expires_at: wallAt(lease.leaseExpiresAt) };
}

/** The screen. */
const snapshot: HijackHandler = async (asked) => {
  const end = requireId(asked);
  const { snapshot: screen } = asked.session.state;
  return {
    ...about(asked, asked.hijackId),
    snapshot: screen ?? null,
    prompt_id: extractPromptId(screen) ?? null,
    ...end,
  };
};

/** What happened since the caller last asked. */
const events: HijackHandler = async (asked) => {
  const end = requireId(asked);
  return { ...about(asked, asked.hijackId), ...eventPage(asked, asked.url.searchParams), ...end };
};

/** Say who may type: whoever holds the hijack, or everybody but a viewer. */
export async function setInputMode(session: Session, { input_mode: mode }: Payload): Promise<Payload> {
  const { state } = session;
  if (mode !== "hijack" && mode !== "open") {
    throw new Refusal(400, "input_mode must be 'hijack' or 'open'");
  }
  if (mode === "open" && state.hijack.session !== undefined) {
    throw new Refusal(409, "Cannot switch to open while hijack is active.");
  }
  state.inputMode = mode;
  await session.broadcastHijackState();
  return { ok: true, input_mode: mode, worker_id: state.workerId };
}

const changeMode: HijackHandler = ({ session, payload }) => setInputMode(session, payload);

/** Let the worker go. Not for the holder of a control link, which is for the terminal. */
const disconnectWorker: HijackHandler = async ({ session }) => {
  if (!(await session.dropWorker("disconnected by operator"))) {
    throw new Refusal(404, "No worker connected.");
  }
  return { ok: true, worker_id: session.state.workerId };
};

/** What there is, by method and by what the path ends with. */
const HANDLERS: Readonly<Record<string, HijackHandler>> = {
  "POST hijack/acquire": acquire,
  "POST heartbeat": heartbeat,
  "POST release": release,
  "POST step": step,
  "POST send": send,
  "GET snapshot": snapshot,
  "GET events": events,
  "POST input_mode": changeMode,
  "POST disconnect_worker": disconnectWorker,
};

/** Answer a request about the hijack, or say that there is nothing at its path. */
export async function handleHijackRequest(asked: SessionRequest): Promise<Response> {
  const { session, request, path, caller } = asked;
  const found = ROUTE.exec(path)?.groups ?? {};
  const handler = HANDLERS[`${request.method} ${found.whole ?? found.verb}`];
  if (handler === undefined || found.session !== session.state.workerId) {
    return notFound(path);
  }
  if (handler === disconnectWorker) {
    requireChange(asked);
  } else if (handler === changeMode) {
    requireDriver(asked);
  } else {
    requireAdmin(caller);
  }
  const payload = await readPayload(request);
  return jsonResponse(await handler({ ...asked, payload, hijackId: found.id as string }));
}
