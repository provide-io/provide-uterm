//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The `/gui/` REST surface: how somebody reaches a remote screen.
 *
 * Port of `provide.uterm.server.bridge.routes.rest_gui`, path-compatible with
 * the C# canonical (`Server/UtermServer.Gui.cs`) and the Go port. Six
 * handlers — attach, screenshot, click, type, key, drag — and what they refuse
 * matters as much as what they do:
 *
 * * **Attaching** needs the capability, a target the caller's tenant may see,
 *   and a protocol this system speaks. The order is the contract: a caller
 *   that could tell "forbidden" from "not found" could enumerate another
 *   tenant's consoles by name, so a target it may not see is simply not
 *   there.
 * * **Reading and injecting** are bound to the principal who took the lease,
 *   not to whoever holds the hijack id. Possession of an unguessable string is not
 *   the same as being the one who asked for it. A lease nobody claimed keeps
 *   the older model, where possession *was* the capability.
 *
 * As with the sibling hijack routes, there is no per-request authentication
 * here: session-level gating is applied by the dependency that protects the
 * hub router. Mount these behind it.
 */

import type { Duplex } from "node:stream";
import { identityIn } from "../auth/tenancy.ts";
import type { Resolver } from "../egress/index.ts";
import {
  type GraphicalTarget,
  type GraphicalTargetScope,
  PROTOCOL_LITEVIRT,
  PROTOCOL_MEMORY,
  scopeForTenant,
} from "../graphical/index.ts";
import { pyStr } from "../pycompat/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { RfbGraphicalSession } from "./rfb.ts";
import { encodeRgbaPng, type GraphicalSession, MemoryGraphicalSession } from "./session.ts";
import { type ConsoleDial, consoleDialOf } from "./upstream.ts";

/** The capability attaching a console needs. */
export const CAP_GRAPHICAL_ATTACH = "graphical.session.attach";

/**
 * What a refused or failed attach tells the caller, as the reference's
 * ATTACH_EGRESS_REFUSED / ATTACH_RFB_FAILED. Fixed text on purpose: the caller
 * named a target id, not a host, so the egress guard's reason (which host, and
 * whether it resolved to metadata or an internal range) and the dial error
 * (which address and port refused) describe the operator's network, not the
 * request. Both are logged with the target id instead.
 */
export const ATTACH_EGRESS_REFUSED = "invalid endpoint: the target's host is not an allowed destination";
export const ATTACH_RFB_FAILED = "rfb connect failed: the console did not accept a session";
export const ATTACH_LITEVIRT_FAILED = "litevirt connect failed: the console did not accept a session";
export const ATTACH_HANDSHAKE_FAILED = "gui handshake failed: the console did not complete the handshake";

/** How long attaching may take, from looking up the console's host until it is ready. */
export const ATTACH_TIMEOUT_S = 15;

/** Key name to X11 keysym, as the C# and Go ports spell it. */
export const GUI_KEY_SYMS: Readonly<Record<string, number>> = {
  Enter: 0xff0d,
  Tab: 0xff09,
  Esc: 0xff1b,
  Backspace: 0xff08,
  Up: 0xff52,
  Down: 0xff54,
  Left: 0xff51,
  Right: 0xff53,
};

/** Button name to the RFB bitmask that stands for it. */
export const GUI_BUTTON_MASKS: Readonly<Record<string, number>> = { left: 1, middle: 2, right: 4 };

/** What a handler answers with. */
export interface RouteResponse {
  status: number;
  body: unknown;
}

/** The hijack lease behind a request. */
export interface GuiLease {
  /** When the lease runs out, on a clock that only counts forward. */
  leaseExpiresAt: number;
  /** Who took it, or nothing for a lease taken before that was recorded. */
  acquiredBy: string | null;
}

/** The hub surface these handlers drive. */
export interface GuiHub {
  getRestSession(workerId: string, hijackId: string): Promise<GuiLease | null>;
}

/** Two clocks read at the same instant. */
export interface Clocks {
  /** Seconds since the epoch. */
  wall: number;
  /** Seconds on a clock that only counts forward from an arbitrary zero. */
  monotonic: number;
}

/** Everything a handler reaches outside the request. */
export interface GuiDeps {
  hub: GuiHub;
  /** The console attached to each worker. */
  consoles: Pick<Map<string, GraphicalSession>, "get" | "set">;
  authz: { hasCapability(principal: unknown, capability: string): Promise<boolean> };
  targets: { get(scope: GraphicalTargetScope, targetId: string): GraphicalTarget | null };
  clock?: () => Clocks;
  /** Refuse consoles at private and loopback addresses. Off by default, as the references have it. */
  blockPrivateConnectorTargets?: boolean;
  /** Connect to one checked address, or reject. TCP unless a test says otherwise. */
  connect?: (address: string, port: number) => Promise<Duplex>;
  /** Certificates a console over TLS is verified against. The platform's unless supplied. */
  ca?: string | undefined;
  /** How a console's name is turned into addresses. The platform's unless a test says otherwise. */
  resolve?: Resolver;
  /** Where a refused or failed attach's detail goes. Defaults to the server logger. */
  logger?: Logger;
}

/** A request, as much of one as these handlers read. */
export interface GuiRequest {
  principal: { tenantId?: unknown; subjectId?: unknown } | null;
  /** The parsed body, or what is said to one that could not be read. */
  body?: unknown;
}

/** A body that could not be read, and the answer to it, once it is known that the caller may do this at all. */
export class RefusedBody {
  readonly answer: RouteResponse;

  constructor(status: number, detail: string) {
    this.answer = { status, body: { detail } };
  }
}

const NO_OBJECT = new RefusedBody(422, "request body must be a JSON object");

/** A lease expiry as a wall-clock instant a client can read. */
export function monoToWall(monotonic: number, clock: () => Clocks): number {
  const now = clock();
  return now.wall + (monotonic - now.monotonic);
}

/**
 * A request's body as an object. Anything else — a list, a number, nothing — is
 * refused, not taken for an empty one, which would click at the corner of the screen.
 */
function bodyOf({ body }: GuiRequest): Record<string, unknown> | RefusedBody {
  return typeof body === "object" && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : NO_OBJECT;
}

/**
 * An integer body field, tolerating one written as text.
 *
 * A client that sent `"12"` meant twelve. One that sent `12.5`, `true` or a
 * list meant something this field cannot hold, and guessing would put the
 * pointer somewhere nobody asked for — so the default stands.
 */
export function intField(body: Record<string, unknown>, key: string, fallback = 0): number {
  const raw = key in body ? body[key] : fallback;
  // The reference tests for a boolean first, because a Python `bool` *is* an
  // `int` and `true` would otherwise be read as the coordinate 1. Here it is
  // simply not a number, so the same answer falls out of the tests below.
  if (typeof raw === "number") {
    return Number.isInteger(raw) ? raw : fallback;
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    return /^[+-]?[0-9]+$/.test(trimmed) ? Number(trimmed) : fallback;
  }
  return fallback;
}

/** A text body field, or the default where it is anything else. */
export function strField(body: Record<string, unknown>, key: string, fallback = ""): string {
  const raw = key in body ? body[key] : fallback;
  return typeof raw === "string" ? raw : fallback;
}

/** The logger an attach failure is written to. */
function attachLogger(deps: GuiDeps): Logger {
  return deps.logger ?? getLogger("provide.uterm.server.gui");
}

/** The message from a thrown value, without assuming it is an Error. */
function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The console `target` describes, or the refusal, which it is too when that takes too long. */
async function consoleInTime(deps: GuiDeps, target: GraphicalTarget): Promise<GraphicalSession | RouteResponse> {
  const limit = new AbortController();
  let timer: NodeJS.Timeout | undefined;
  // Whoever asked is answered now, and not when all that was begun has ended.
  const late = new Promise<RouteResponse>((resolve) => {
    timer = setTimeout(() => {
      attachLogger(deps).info({ target: target.targetId }, "gui_attach_timed_out");
      resolve({ status: 502, body: { error: ATTACH_HANDSHAKE_FAILED } });
      limit.abort(new Error("the console was not ready in time"));
    }, ATTACH_TIMEOUT_S * 1000);
  });
  try {
    return await Promise.race([openConsole(deps, target, limit.signal), late]);
  } finally {
    clearTimeout(timer);
  }
}

/** The console `target` describes, or the refusal. Nothing stays connected when it is `over` before that. */
async function openConsole(
  deps: GuiDeps,
  target: GraphicalTarget,
  over: AbortSignal,
): Promise<GraphicalSession | RouteResponse> {
  const protocol = target.protocol.trim().toLowerCase();
  if (protocol === PROTOCOL_MEMORY) {
    // Floored at one pixel: a size the framebuffer would refuse can only come
    // from a store written behind the registry's back, and refusing to serve is
    // worse than serving something small.
    return new MemoryGraphicalSession(Math.max(1, target.width), Math.max(1, target.height));
  }
  let dial: ConsoleDial | undefined;
  try {
    dial = consoleDialOf(target);
  } catch (error) {
    return { status: 403, body: { error: `invalid endpoint: ${errorText(error)}` } };
  }
  if (dial === undefined) {
    return { status: 501, body: { error: `graphical protocol not supported: ${protocol}` } };
  }
  let addresses: readonly string[];
  try {
    // Connector-grade egress before the dial, as the references do: a tenant
    // who can name a target must not be able to name 169.254.169.254.
    // blockPrivate stays off by default because reaching an internal console
    // is the point; cloud-metadata is refused either way.
    addresses = await dial.addresses({
      blockPrivate: deps.blockPrivateConnectorTargets ?? false,
      resolve: deps.resolve,
    });
  } catch (error) {
    attachLogger(deps).info(
      { target: target.targetId, host: dial.host, reason: diagnosticCode(error) },
      "gui_attach_egress_blocked",
    );
    return { status: 403, body: { error: ATTACH_EGRESS_REFUSED } };
  }
  // The registry entry is valid and the console is not answering, which is
  // the gateway's failure and not that of the request. Go, which litevirt is
  // from, tells one that is not reached from one that does not go on.
  const isLitevirt = protocol === PROTOCOL_LITEVIRT;
  let failure = isLitevirt
    ? { status: 500, body: { error: ATTACH_LITEVIRT_FAILED } }
    : { status: 502, body: { error: ATTACH_RFB_FAILED } };
  try {
    const stream = await dial.open(addresses, { connect: deps.connect, ca: deps.ca, over });
    if (isLitevirt) {
      failure = { status: 502, body: { error: ATTACH_HANDSHAKE_FAILED } };
    }
    return await RfbGraphicalSession.over(stream);
  } catch (error) {
    attachLogger(deps).info({ target: target.targetId, error: diagnosticCode(error) }, `gui_attach_${protocol}_failed`);
    return failure;
  }
}

/** Attach a graphical session to a worker. */
export async function guiAttach(deps: GuiDeps, request: GuiRequest, workerId: string): Promise<RouteResponse> {
  // First, so a refusal says nothing about which targets exist.
  if (!(await deps.authz.hasCapability(request.principal, CAP_GRAPHICAL_ATTACH))) {
    return { status: 403, body: { error: "insufficient privileges" } };
  }

  const body = bodyOf(request);
  if (body instanceof RefusedBody) {
    return body.answer;
  }
  const targetId = strField(body, "target_id").trim();
  if (targetId === "") {
    return { status: 422, body: { error: "target_id is required for gui attach" } };
  }

  const tenantId = request.principal?.tenantId;
  const scope = scopeForTenant(typeof tenantId === "string" ? tenantId : "");
  if (scope === null) {
    return { status: 403, body: { error: "graphical target access denied" } };
  }

  const target = deps.targets.get(scope, targetId);
  if (target === null) {
    // Not "forbidden": a caller able to tell the two apart could enumerate
    // another tenant's consoles by name.
    return { status: 404, body: { error: "target not found" } };
  }

  const session = await consoleInTime(deps, target);
  if (isRefusal(session)) {
    return session;
  }
  try {
    // Or its socket stays open for as long as this process runs.
    deps.consoles.get(workerId)?.close?.();
  } catch (error) {
    attachLogger(deps).debug({ error: diagnosticCode(error) }, "gui_attach_previous_close_failed");
  }
  deps.consoles.set(workerId, session);
  return { status: 200, body: { ok: true, target_id: targetId } };
}

/** Capture the console behind an active lease the caller owns. */
export async function guiScreenshot(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<RouteResponse> {
  const leased = await requireSession(deps, request, workerId, hijackId);
  if (isRefusal(leased)) {
    return leased;
  }
  const { gui, lease } = leased;
  const image = gui.screenshot();
  const png = encodeRgbaPng(image.width, image.height, image.pixels);
  return {
    status: 200,
    body: {
      ok: true,
      worker_id: workerId,
      hijack_id: hijackId,
      screenshot: Buffer.from(png).toString("base64"),
      lease_expires_at: monoToWall(lease.leaseExpiresAt, deps.clock ?? systemClock),
    },
  };
}

/** The two clocks, read from this runtime. */
function systemClock(): Clocks {
  return { wall: Date.now() / 1000, monotonic: performance.now() / 1000 };
}

/** A console, and the lease it is reached through. */
interface LeasedConsole {
  gui: GraphicalSession;
  lease: GuiLease;
}

/**
 * The console behind an active lease the caller owns, or the refusal.
 *
 * Reading it and driving it are both principal-bound: the caller must be the
 * one who took the lease, not merely hold the hijack id. A lease nobody claimed keeps the
 * older model, where possession of an unguessable string *was* the capability.
 */
async function requireSession(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<LeasedConsole | RouteResponse> {
  const lease = await deps.hub.getRestSession(workerId, hijackId);
  if (lease === null) {
    return { status: 404, body: { error: "Invalid or expired hijack session." } };
  }
  const requester = principalSubject(request);
  if (lease.acquiredBy !== null && requester !== lease.acquiredBy) {
    return { status: 403, body: { error: "hijack lease not owned by caller" } };
  }
  const gui = deps.consoles.get(workerId);
  if (gui === undefined) {
    return { status: 404, body: { error: "No graphical session attached." } };
  }
  return { gui, lease };
}

/**
 * Who is asking, among the people of every tenant, or nobody.
 *
 * A principal that never arrived and one carrying no subject are the same
 * thing here — neither may inherit somebody else's lease.
 */
function principalSubject(request: GuiRequest): string | null {
  const { subjectId = null, tenantId = null } = request.principal ?? {};
  return subjectId === null ? null : identityIn(tenantId === null ? null : pyStr(tenantId), pyStr(subjectId));
}

/** Whether a resolution came back as a refusal. */
function isRefusal(value: object): value is RouteResponse {
  return "status" in value;
}

/** Inject a pointer click. */
export async function guiClick(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<RouteResponse> {
  const leased = await requireSession(deps, request, workerId, hijackId);
  if (isRefusal(leased)) {
    return leased;
  }
  const { gui } = leased;
  const body = bodyOf(request);
  if (body instanceof RefusedBody) {
    return body.answer;
  }
  const button = strField(body, "button", "left");
  const mask = GUI_BUTTON_MASKS[button];
  if (mask === undefined) {
    return { status: 422, body: { error: "invalid button: must be left, middle, or right" } };
  }
  const x = intField(body, "x");
  const y = intField(body, "y");
  // Down then up: a button left held drags everything the pointer touches
  // afterwards.
  gui.injectPointer(x, y, mask);
  gui.injectPointer(x, y, 0);
  return { status: 200, body: { ok: true } };
}

/** Inject typed text, a character at a time. */
export async function guiType(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<RouteResponse> {
  const leased = await requireSession(deps, request, workerId, hijackId);
  if (isRefusal(leased)) {
    return leased;
  }
  const { gui } = leased;
  const body = bodyOf(request);
  if (body instanceof RefusedBody) {
    return body.answer;
  }
  // By code point, as the reference iterates: split into two, a single emoji
  // would arrive as two keys that are not the one that was typed.
  for (const character of strField(body, "text")) {
    const keySym = character.codePointAt(0) as number;
    gui.injectKey(keySym, true);
    gui.injectKey(keySym, false);
  }
  return { status: 200, body: { ok: true } };
}

/** Inject a named key. */
export async function guiKey(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<RouteResponse> {
  const leased = await requireSession(deps, request, workerId, hijackId);
  if (isRefusal(leased)) {
    return leased;
  }
  const { gui } = leased;
  const body = bodyOf(request);
  if (body instanceof RefusedBody) {
    return body.answer;
  }
  // A name nobody knows sends nothing rather than a refusal, as the reference
  // does: the key table is a convenience, not the contract.
  const keySym = GUI_KEY_SYMS[strField(body, "key_name")] ?? 0;
  gui.injectKey(keySym, true);
  gui.injectKey(keySym, false);
  return { status: 200, body: { ok: true } };
}

/** Inject a pointer drag. */
export async function guiDrag(
  deps: GuiDeps,
  request: GuiRequest,
  workerId: string,
  hijackId: string,
): Promise<RouteResponse> {
  const leased = await requireSession(deps, request, workerId, hijackId);
  if (isRefusal(leased)) {
    return leased;
  }
  const { gui } = leased;
  const body = bodyOf(request);
  if (body instanceof RefusedBody) {
    return body.answer;
  }
  const startX = intField(body, "start_x");
  const startY = intField(body, "start_y");
  const endX = intField(body, "end_x");
  const endY = intField(body, "end_y");
  // Held between the two points, then released where it lands.
  gui.injectPointer(startX, startY, 1);
  gui.injectPointer(endX, endY, 1);
  gui.injectPointer(endX, endY, 0);
  return { status: 200, body: { ok: true } };
}
