//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The lease routes: `/worker/{worker_id}/hijack/...`.
 *
 * Port of `provide.uterm.server.bridge.routes.rest` together with the gate in
 * front of it, `provide.uterm.server.app.hub_authz`. The two are separate
 * modules in the reference for a reason worth restating: the hub's router
 * carries *no* authentication of its own, and the gate is the only thing
 * standing between an unauthenticated caller and control of somebody's
 * terminal. Here they are one file so that neither can be mounted without the
 * other.
 *
 * ## Two envelopes, and which is which
 *
 * The gate refuses with `detail` — it is the framework's own refusal, the same
 * one every other route in the application produces. The lease routes refuse
 * with `error` — that is the hub router's shape. Both are the reference's, and
 * a port that picked one for everything would be wrong half the time.
 *
 * The split is not arbitrary once you see where each refusal comes from:
 *
 * | Refusal | Envelope | Whose |
 * |---|---|---|
 * | 401 not authenticated | `detail` | the gate |
 * | 404 unknown session | `detail` | the gate |
 * | 403 insufficient privileges | `detail` | the gate |
 * | 409 open mode / already hijacked | `error` | the lease |
 * | 404 invalid or expired lease | `error` | the lease |
 *
 * Note the wording of the gate's 404 as well as its shape: it calls the thing
 * a *session* even though the route is a worker route. One thing has two names
 * depending on which side of the hub you stand on, and the message uses the
 * name the caller configured it under.
 *
 * ## The budget, and where it sits
 *
 * Acquires, sends and steps are charged against the caller's address and
 * answered `429 {"error": "rate_limited"}` over the limit. Three things about
 * that are the reference's and are observable from outside:
 *
 * * **Behind the gate.** An unauthenticated flood gets 401, not 429, and a
 *   caller who may not touch the session gets 403. Nobody learns the budget
 *   without a credential that works.
 * * **In front of the lease.** A send over the budget is 429 even when the
 *   lease it names does not exist — the limiter runs before the lookup, so a
 *   flood of guessed lease ids costs the guesser its budget rather than
 *   telling it which guesses were wrong.
 * * **Nothing else is charged.** `heartbeat`, `snapshot` and `release` are
 *   free, which is what keeps a lease from being rate limited into expiring.
 *
 * ## The worker's own mode route
 *
 * `POST /worker/{id}/input_mode` is not a lease route — it is the reference's
 * `rest_workerctl`, a sibling module — but it is served here because the gate
 * is here and it needs the same one. It asks for a different capability
 * (`session.control.mode`, which an operator holds, rather than
 * `session.control.hijack`, which only an administrator does), and it is what
 * a worker calls to say which mode it came up in.
 *
 * It is refused while a lease is held, where the *session* route
 * (`POST /api/sessions/{id}/mode`) succeeds and force-releases. The difference
 * is authority rather than mechanism: an operator opening a session is
 * entitled to take it back from whoever holds the lease, and a worker is not —
 * `open` means everyone may type, so a worker that could flip it would end the
 * holder's exclusivity while their lease still answered heartbeats.
 *
 * Both routes end at the same hub method, which is where the reference keeps
 * the guard. Nothing here re-implements it.
 *
 * ## What is not here
 *
 * The events poll (`GET .../hijack/{id}/events`) is not bound, and neither is
 * `POST /worker/{id}/disconnect_worker` — the reference's other worker-control
 * route, which is an administrator's. Both are stated in the roadmap rather
 * than approximated.
 */

import { identityOf } from "../auth/tenancy.ts";
import { parseJson } from "../control-channel/index.ts";
import { extractPromptId, type HijackSession, type InputMode } from "../hub/index.ts";
import type { AuthorizableSession } from "./authorization.ts";
import { typedKeys } from "./event-log.ts";
import type { InputPolicyContext } from "./input-policy.ts";
import { LEASE_READS } from "./lease-reads.ts";
import { QueryReader } from "./query-params.ts";
import { admitRestInput, INVALID_LEASE_ERROR } from "./rest-input.ts";
import { decoded, HIJACK_IN_PATH, SESSION_IN_PATH } from "./route-binding.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionRegistry } from "./session-registry.ts";

/** The refusal every unauthenticated request gets, whatever it asked for. */
export const HIJACK_UNAUTHENTICATED_DETAIL = "authentication required";

/** What an acquire is refused with when the session is open to everyone. */
export const OPEN_MODE_ERROR = "Hijack not available in open input mode.";

/** What an acquire is refused with when somebody else already holds it. */
export const ALREADY_HIJACKED_ERROR = "Worker is already hijacked.";

/** What every lease route says when the worker's socket has gone. */
export const NO_WORKER_ERROR = "No worker connected for this session.";

/** All a caller over its budget is told. It names no window and no deadline. */
export const RATE_LIMITED_ERROR = "rate_limited";

/** What the mode route says when the hub has no worker under that id. */
export const WORKER_MODE_NO_WORKER_ERROR = "No worker registered.";

/** What the mode route says when a lease is standing in the way. */
export const WORKER_MODE_ACTIVE_HIJACK_ERROR = "Cannot switch to open while hijack is active.";

/**
 * What this port substitutes for the reference's per-field validation list.
 *
 * The reference validates this route's body with its framework's model, so an
 * `input_mode` outside the two permitted values is refused with a list of
 * per-field errors rather than a sentence. Reproducing that envelope is a unit
 * of its own and no scenario reads it, so the status is held exactly and the
 * body is this port's own one-string `detail` — the same divergence the path
 * parameters and the query validators already carry.
 *
 * Note that the *session* route's 422 is a real sentence in the reference too
 * (`session-routes.ts`'s `INPUT_MODE_DETAIL`), because that one is hand-written rather
 * than generated. Two routes onto one field, refused in two envelopes, and
 * both are the reference's.
 */
export const WORKER_MODE_INVALID_BODY_DETAIL = "invalid request body parameters";

/**
 * The bucket a caller with no address of its own is charged to.
 *
 * One shared bucket rather than one apiece: a caller the runtime could not
 * name would otherwise be the one caller with no limit.
 */
export const UNKNOWN_CLIENT = "unknown";

/** How long a guarded send waits for its prompt, in milliseconds. */
const SEND_GUARD_TIMEOUT_MS = 1500;

/** How often a guarded send re-reads the screen, in milliseconds. */
const SEND_GUARD_INTERVAL_MS = 100;

/** As much of a caller as a lease decision reads. */
export interface HijackPrincipal {
  subject_id: string;
  tenant_id?: string | null | undefined;
  roles: ReadonlySet<string>;
  scopes: ReadonlySet<string>;
  admin_session_scope?: string | null | undefined;
  /** The token's claims, which a share-viewer revocation reads `iat` from. */
  claims?: Readonly<Record<string, unknown>> | undefined;
  /** The tunnel link the caller holds besides. */
  link?: HijackPrincipal | undefined;
}

/** What the lease routes are served from. */
export interface HijackRouteOptions {
  hub: SessionHub;
  registry: SessionRegistry;
  /** Who is asking, already resolved. */
  principal: HijackPrincipal;
  /** Whether the caller presented a credential that verified. */
  authenticated: boolean;
  /**
   * Where the request came from, as the socket reports it.
   *
   * The connection's own address and never a forwarded header: behind a proxy
   * this collapses every caller into one bucket, which is a worse limit but a
   * real one — a header a client writes is a budget a client picks. The
   * reference says the same thing in the same place, and for the same reason.
   */
  clientAddress?: string | undefined;
}

/** One refusal, in the shape the framework — and so the gate — emits. */
function detail(status: number, message: string, headers: Record<string, string> = {}): Response {
  return Response.json({ detail: message }, { status, headers });
}

/** The gate's refusal, which whoever watches the sessions is told of. */
function denied(
  { hub, principal }: HijackRouteOptions,
  workerId: string,
  reason: "unknown_session" | "read_denied" | "mutate_denied",
): Response {
  const [status, message] =
    reason === "unknown_session" ? [404, `unknown session: ${workerId}`] : [403, "insufficient privileges"];
  hub.report("auth.denied", workerId, { principal: principal.subject_id, metadata: { status, reason } });
  return detail(status, message);
}

/** One refusal, in the shape the lease routes emit. */
function leaseError(status: number, message: string): Response {
  return Response.json({ error: message }, { status });
}

/** The parts of a `/worker/...` path, or nothing when it is not one. */
interface HijackPath {
  workerId: string;
  /** Absent for `acquire`, which names no lease because it creates one. */
  hijackId?: string;
  verb: string;
}

/**
 * Read a `/worker/{id}/hijack/...` path.
 *
 * Returns nothing for a path that is not one at all — the caller falls
 * through to the rest of the application rather than answering for it.
 */
export function parseHijackPath(path: string): HijackPath | undefined {
  const segments = path.split("/");
  // Leading empty segment, `worker`, the id, `hijack`, then one or two more.
  if (segments.length < 5 || segments[0] !== "" || segments[1] !== "worker" || segments[3] !== "hijack") {
    return undefined;
  }
  const workerId = decoded(segments[2] as string);
  if (segments.length === 5) {
    return { workerId, verb: segments[4] as string };
  }
  if (segments.length === 6) {
    return { workerId, hijackId: segments[4] as string, verb: segments[5] as string };
  }
  return undefined;
}

/**
 * Read a `/worker/{id}/{verb}` path, for the verbs that are not lease routes.
 *
 * Returns nothing for anything else, `disconnect_worker` included, which is
 * answered in `worker-routes.ts`.
 */
export function parseWorkerControlPath(path: string): { workerId: string; verb: string } | undefined {
  const segments = path.split("/");
  if (segments.length !== 4 || segments[0] !== "" || segments[1] !== "worker") {
    return undefined;
  }
  const verb = segments[3] as string;
  return WORKER_CONTROL_VERBS.has(verb) ? { workerId: decoded(segments[2] as string), verb } : undefined;
}

/** The worker-control verbs this port serves, and the capability each needs. */
const WORKER_CONTROL_VERBS: ReadonlyMap<string, string> = new Map([["input_mode", "session.control.mode"]]);

/** Whether a verb reads the session rather than driving it. */
const READ_VERBS: ReadonlySet<string> = new Set(LEASE_READS.keys());

/** The verbs that name a lease, and the method each is called with. */
const LEASED_VERBS: ReadonlyMap<string, string> = new Map([
  ["heartbeat", "POST"],
  ["snapshot", "GET"],
  ["events", "GET"],
  ["send", "POST"],
  ["step", "POST"],
  ["release", "POST"],
]);

/** What one charged verb spends from, and what it counts when it is refused. */
interface RatePolicy {
  /** Spend one token, and say whether there was one. */
  charge(hub: SessionHub, clientId: string): boolean;
  /** The counter a refusal increments. Per verb, though two share a budget. */
  metric: string;
}

/**
 * The verbs that cost something, and what each costs it against.
 *
 * `send` and `step` spend from one budget under two counters: they are the
 * two ways of driving a held terminal, and a caller throttled on one that
 * could carry on through the other would not be throttled at all.
 */
const RATE_LIMITED: ReadonlyMap<string, RatePolicy> = new Map([
  [
    "acquire",
    {
      charge: (hub: SessionHub, clientId: string) => hub.limiter.allowRestAcquire(clientId),
      metric: "rest_acquire_rate_limited_total",
    },
  ],
  [
    "send",
    {
      charge: (hub: SessionHub, clientId: string) => hub.limiter.allowRestSend(clientId),
      metric: "rest_send_rate_limited_total",
    },
  ],
  [
    "step",
    {
      charge: (hub: SessionHub, clientId: string) => hub.limiter.allowRestSend(clientId),
      metric: "rest_step_rate_limited_total",
    },
  ],
]);

/** Which bucket a request is charged to, given the address it arrived from. */
function clientIdOf(address: string | undefined): string {
  return address === undefined || address === "" ? UNKNOWN_CLIENT : address;
}

/**
 * Charge this request against its budget, and refuse it when it is over.
 *
 * @returns The refusal, or nothing when the verb is free or the caller had a
 *   token left.
 */
function overBudget({ workerId, verb }: HijackPath, options: HijackRouteOptions): Response | undefined {
  const policy = RATE_LIMITED.get(verb);
  if (policy === undefined) {
    return undefined;
  }
  const clientId = clientIdOf(options.clientAddress);
  if (policy.charge(options.hub, clientId)) {
    return undefined;
  }
  options.hub.store.metric(policy.metric);
  options.hub.report("rate_limit.triggered", workerId, {
    metadata: { client_id: clientId, limit_type: `rest_${verb}` },
  });
  return leaseError(429, RATE_LIMITED_ERROR);
}

/** The body of a request, or an empty object when there is not one. */
export async function readJsonBody(request: Request): Promise<Record<string, unknown>> {
  try {
    const parsed = parseJson(await request.text());
    return typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : {};
  } catch {
    // A body that is absent or malformed is the same as one that said
    // nothing: every field below has a default, and the reference's model
    // validates an empty payload for exactly that reason.
    return {};
  }
}

/**
 * Answer a `/worker/...` request, or hand the path back untouched.
 *
 * Leases first, then the worker-control verbs: the two families share the
 * gate and nothing else, and no path is both.
 *
 * @returns The response, or `undefined` when the path belongs to somebody
 *   else.
 */
export async function handleHijackRequest(
  request: Request,
  options: HijackRouteOptions,
): Promise<Response | undefined> {
  const url = new URL(request.url);
  const parsed = parseHijackPath(url.pathname);
  if (parsed !== undefined) {
    return await answer(request, parsed, options);
  }
  const control = parseWorkerControlPath(url.pathname);
  if (control !== undefined) {
    return await answerControl(request, control.workerId, control.verb, options);
  }
  return undefined;
}

/**
 * One worker-control request, once its path has been read.
 *
 * The same gate the lease routes go through, in the same order — path, method,
 * credential, existence, privilege — differing only in the capability it
 * demands. Existence comes after the credential so that nobody can enumerate
 * session ids by watching whether the refusal is 401 or 404.
 */
async function answerControl(
  request: Request,
  workerId: string,
  verb: string,
  options: HijackRouteOptions,
): Promise<Response> {
  if (!SESSION_IN_PATH.test(workerId)) {
    return detail(422, "invalid route path parameters");
  }
  if (request.method.toUpperCase() !== "POST") {
    return detail(405, "Method Not Allowed", { Allow: "POST" });
  }
  if (!options.authenticated) {
    return detail(401, HIJACK_UNAUTHENTICATED_DETAIL);
  }
  const { hub, principal } = options;
  const session = options.registry.definition(workerId);
  if (session === undefined || !(await hub.authorization.canKnowOf(principal, session))) {
    return denied(options, workerId, "unknown_session");
  }
  // Present, because `parseWorkerControlPath` only returns verbs it is keyed
  // by. Nothing is charged against the rate limiter here: the reference meters
  // acquires, sends and steps, and metering a mode change would let a flood of
  // them throttle the routes that drive a held terminal.
  if (!(await hub.authorization.canDriveSession(principal, session, WORKER_CONTROL_VERBS.get(verb) as string))) {
    return denied(options, workerId, "mutate_denied");
  }
  return await setWorkerInputMode(request, workerId, hub);
}

/**
 * Move one worker between `open` and `hijack`, at the worker's own request.
 *
 * The guard is the hub's and stays there — `setInputMode` is the same method
 * the WebSocket hello path goes through, so every way onto the field is
 * guarded rather than only this one. All that is decided here is which status
 * each of the hub's two refusals is worth.
 *
 * The value is read exactly as it arrives. The reference validates it against
 * a pattern with no trimming, unlike the session route which strips first, so
 * a padded `" open"` is refused here and obeyed there.
 */
async function setWorkerInputMode(request: Request, workerId: string, hub: SessionHub): Promise<Response> {
  const mode = (await readJsonBody(request)).input_mode;
  if (typeof mode !== "string" || !INPUT_MODES.has(mode)) {
    return detail(422, WORKER_MODE_INVALID_BODY_DETAIL);
  }
  const result = await hub.setInputMode(workerId, mode as InputMode);
  if (!result.ok) {
    // The session registry and the hub's worker table are not the same table:
    // a configured session whose connector never came up is past the gate and
    // still unknown here, which is the only way this 404 is reached.
    return result.reason === "not_found"
      ? leaseError(404, WORKER_MODE_NO_WORKER_ERROR)
      : leaseError(409, WORKER_MODE_ACTIVE_HIJACK_ERROR);
  }
  return Response.json({ ok: true, input_mode: mode, worker_id: workerId });
}

/** The refusal a path's own grammar earns, or nothing when it is well-formed. */
function malformed(parsed: HijackPath): Response | undefined {
  if (!SESSION_IN_PATH.test(parsed.workerId)) {
    return detail(422, "invalid route path parameters");
  }
  if (parsed.hijackId !== undefined && !HIJACK_IN_PATH.test(parsed.hijackId)) {
    return detail(422, "invalid route path parameters");
  }
  return undefined;
}

/** The method a verb is called with, or nothing when no verb matches. */
function methodFor(parsed: HijackPath): string | undefined {
  if (parsed.hijackId === undefined) {
    return parsed.verb === "acquire" ? "POST" : undefined;
  }
  return LEASED_VERBS.get(parsed.verb);
}

/** One lease request, once its path has been read. */
async function answer(request: Request, parsed: HijackPath, options: HijackRouteOptions): Promise<Response> {
  const bad = malformed(parsed);
  if (bad !== undefined) {
    return bad;
  }
  const expected = methodFor(parsed);
  if (expected === undefined) {
    // A verb nobody defined is not a route at all, which is a 404 rather than
    // a refusal — the same answer the reference's router reaches.
    return detail(404, "Not Found");
  }
  if (request.method.toUpperCase() !== expected) {
    return detail(405, "Method Not Allowed", { Allow: expected });
  }

  // The gate, in its order: authenticate, then find the session, then decide
  // what this caller may do to it. Existence comes second so that nobody can
  // enumerate session ids by watching whether the refusal is 401 or 404.
  if (!options.authenticated) {
    return detail(401, HIJACK_UNAUTHENTICATED_DETAIL);
  }
  const { hub, principal } = options;
  const session = options.registry.definition(parsed.workerId);
  if (session === undefined || !(await hub.authorization.canKnowOf(principal, session))) {
    return denied(options, parsed.workerId, "unknown_session");
  }
  const reads = READ_VERBS.has(parsed.verb);
  const allowed = reads
    ? await hub.authorization.canReadSession(principal, session)
    : await hub.authorization.canDriveSession(principal, session, "session.control.hijack");
  if (!allowed) {
    return denied(options, parsed.workerId, reads ? "read_denied" : "mutate_denied");
  }

  // After the gate and before anything is looked up: a caller who cannot get
  // past the gate never spends a token, and a caller who is over the budget
  // is told so rather than told whether the lease they named exists.
  const refused = overBudget(parsed, options);
  if (refused !== undefined) {
    return refused;
  }

  if (parsed.hijackId === undefined) {
    return await acquire(request, parsed.workerId, options);
  }
  const { workerId, hijackId, verb } = parsed;
  const read = LEASE_READS.get(verb);
  if (read !== undefined) {
    const query = new QueryReader(new URL(request.url).searchParams);
    return await read({ hub: options.hub, workerId, hijackId, query, reader: options });
  }
  return await throughLease(request, workerId, hijackId, verb, options);
}

/** Take the lease. */
async function acquire(request: Request, workerId: string, options: HijackRouteOptions): Promise<Response> {
  const hub = options.hub;
  const body = await readJsonBody(request);
  // The reference's model defaults: a caller that names neither is an
  // `operator` holding the lease for ninety seconds.
  const owner = String(body.owner ?? "operator");
  const leaseSeconds = hub.clampLease(Number(body.lease_s ?? 90));

  await hub.lease.cleanupExpired(workerId);
  const hijackId = crypto.randomUUID();
  const wallNow = hub.wallNow();
  const result = await hub.lease.tryAcquireRest(workerId, {
    owner,
    leaseSeconds,
    hijackId,
    now: hub.monotonic(),
    // The *authenticated* subject, which is not the self-declared `owner`
    // label: release checks ownership against this one.
    acquiredBy: identityOf(options.principal),
  });
  if (!result.ok) {
    if (result.reason !== "already_hijacked") {
      // The pause reached a worker that was not there, or was not sent at
      // all. Either way the worker must not be left believing it is held.
      await hub.sendWorker(workerId, {
        type: "control",
        action: "resume",
        owner,
        lease_s: 0,
        hijack_id: hijackId,
        ts: wallNow,
      });
    }
    return leaseError(409, refusalFor(result.reason));
  }
  hub.report("hijack.acquired", workerId, {
    principal: owner,
    metadata: { hijack_type: "rest", lease_s: leaseSeconds },
  });
  hub.store.metric("hijack_acquires_total");
  hub.store.notifyHijackChanged(workerId, { enabled: true, owner });
  await hub.appendEvent(workerId, "hijack_acquired", { hijack_id: hijackId, owner, lease_s: leaseSeconds });
  await hub.router.broadcastHijackState(workerId);
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    lease_expires_at: wallNow + leaseSeconds,
    owner,
  });
}

/** What a refused acquire is told, by the reason the lease manager gave. */
function refusalFor(reason?: string): string {
  if (reason === "already_hijacked") {
    return ALREADY_HIJACKED_ERROR;
  }
  if (reason === "open_mode") {
    return OPEN_MODE_ERROR;
  }
  return NO_WORKER_ERROR;
}

/** Every route that acts through a lease somebody already holds. */
async function throughLease(
  request: Request,
  workerId: string,
  hijackId: string,
  verb: string,
  options: HijackRouteOptions,
): Promise<Response> {
  const hub = options.hub;
  const held = await hub.lease.getRestSession(workerId, hijackId);
  if (held === undefined) {
    return leaseError(404, INVALID_LEASE_ERROR);
  }
  if (verb === "heartbeat") {
    return await heartbeat(request, workerId, hijackId, held.owner, hub);
  }
  if (verb === "send") {
    return await send(request, workerId, hijackId, held.leaseExpiresAt, options);
  }
  if (verb === "step") {
    return await step(workerId, hijackId, held.owner, held.leaseExpiresAt, hub);
  }
  return await release(workerId, hijackId, held, options);
}

/** Keep the lease alive. */
async function heartbeat(
  request: Request,
  workerId: string,
  hijackId: string,
  owner: string,
  hub: SessionHub,
): Promise<Response> {
  const body = await readJsonBody(request);
  const leaseSeconds = hub.clampLease(Number(body.lease_s ?? 90));
  const expires = await hub.lease.extendLease(workerId, hijackId, owner, leaseSeconds, hub.monotonic());
  if (expires === undefined) {
    return leaseError(404, INVALID_LEASE_ERROR);
  }
  await hub.appendEvent(workerId, "hijack_heartbeat", { hijack_id: hijackId, lease_s: leaseSeconds });
  await hub.router.broadcastHijackState(workerId);
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    lease_expires_at: hub.monoToWall(expires),
  });
}

/** Who is typing, as the input policy is told. */
function typist(hub: SessionHub, principal: HijackPrincipal, workerId: string): InputPolicyContext {
  return {
    workerId,
    clientId: principal.subject_id,
    role: hub.policyRole(principal),
    action: "input",
    // These two and no more: the policy engine is not to have the token's claims.
    metadata: { principal: { subject_id: principal.subject_id, roles: [...principal.roles].sort() } },
  };
}

/** Type through the lease. */
async function send(
  request: Request,
  workerId: string,
  hijackId: string,
  fallbackExpires: number,
  { hub, principal }: HijackRouteOptions,
): Promise<Response> {
  const body = await readJsonBody(request);
  let keys = String(body.keys ?? "");
  if (keys === "") {
    return leaseError(400, "keys must not be empty.");
  }
  if (keys.length > hub.maxInputChars) {
    return leaseError(400, `keys too long: ${keys.length} > ${hub.maxInputChars}`);
  }
  const guard = await hub.polling.waitForGuard(workerId, {
    ...(typeof body.expect_prompt_id === "string" ? { expectPromptId: body.expect_prompt_id } : {}),
    ...(typeof body.expect_regex === "string" ? { expectRegex: body.expect_regex } : {}),
    timeoutMs: Number(body.timeout_ms ?? SEND_GUARD_TIMEOUT_MS),
    pollIntervalMs: Number(body.poll_interval_ms ?? SEND_GUARD_INTERVAL_MS),
  });
  if (!guard.matched) {
    return Response.json(
      {
        // The coordinator names its own reason on every refusal — the guard
        // it would not compile and the screen that never arrived alike — so
        // there is nothing here to stand in for.
        error: guard.reason as string,
        current_prompt_id: extractPromptId(guard.snapshot) ?? null,
      },
      { status: 409 },
    );
  }
  if (hub.inputPolicy !== undefined) {
    const typing = { hub, hijackId, context: typist(hub, principal, workerId) };
    const admitted = await admitRestInput(hub.inputPolicy, typing, keys);
    if (admitted instanceof Response) {
      return admitted;
    }
    keys = admitted;
  }
  // Checked again after the waits: a lease can lapse or be replaced meanwhile,
  // and keystrokes must never be sent on a lease that is gone.
  const refusedBy = await hub.typeThroughLease(workerId, hijackId, keys);
  if (refusedBy !== undefined) {
    return refusedBy === "no_worker" ? leaseError(409, NO_WORKER_ERROR) : leaseError(404, INVALID_LEASE_ERROR);
  }
  await hub.appendEvent(workerId, "hijack_send", { hijack_id: hijackId, keys: typedKeys(keys) });
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    sent: keys,
    matched_prompt_id: extractPromptId(guard.snapshot) ?? null,
    lease_expires_at: hub.monoToWall(await hub.lease.getFreshExpiry(workerId, hijackId, fallbackExpires)),
  });
}

/** Let the paused worker past one checkpoint. */
async function step(
  workerId: string,
  hijackId: string,
  owner: string,
  fallbackExpires: number,
  hub: SessionHub,
): Promise<Response> {
  if (!(await hub.lease.checkValid(workerId, hijackId))) {
    return leaseError(404, INVALID_LEASE_ERROR);
  }
  const sent = await hub.sendWorker(workerId, {
    type: "control",
    action: "step",
    owner,
    lease_s: 0,
    ts: hub.wallNow(),
  });
  if (!sent) {
    return leaseError(409, NO_WORKER_ERROR);
  }
  await hub.appendEvent(workerId, "hijack_step", { hijack_id: hijackId });
  hub.store.metric("hijack_steps_total");
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    lease_expires_at: hub.monoToWall(await hub.lease.getFreshExpiry(workerId, hijackId, fallbackExpires)),
  });
}

/**
 * Whether a caller may drop a lease: whoever took it, the session's owner, or
 * an administrator, but by a link nobody of another tenant is either of the
 * last two. A lease with no acquirer recorded keeps the older
 * model: possession of the unguessable id is the capability.
 */
async function mayRelease(
  { hub, principal }: HijackRouteOptions,
  held: HijackSession,
  session: AuthorizableSession,
): Promise<boolean> {
  return (
    held.acquiredBy === undefined ||
    held.acquiredBy === identityOf(principal) ||
    ((await hub.authorization.belongs(principal, session)) &&
      ((await hub.authorization.isOwner(principal, session)) || (await hub.authorization.isAdmin(principal))))
  );
}

/** Give the lease back. */
async function release(
  workerId: string,
  hijackId: string,
  held: HijackSession,
  options: HijackRouteOptions,
): Promise<Response> {
  const hub = options.hub;
  const owner = held.owner;
  // Present, because the gate found it.
  const session = options.registry.definition(workerId) as AuthorizableSession;
  if (!(await mayRelease(options, held, session))) {
    return leaseError(403, "Not the lease owner.");
  }
  const { ok, shouldResume } = await hub.lease.releaseRest(workerId, hijackId);
  if (!ok) {
    return leaseError(404, INVALID_LEASE_ERROR);
  }
  // Re-checked: a concurrent acquire may have taken the worker between the
  // release above and the resume below, and resuming then would unpause a
  // session somebody else is now driving.
  if (shouldResume && !(await hub.lease.stillHijacked(workerId))) {
    await hub.sendWorker(workerId, { type: "control", action: "resume", owner, lease_s: 0, ts: hub.wallNow() });
  }
  // Always, whether or not a resume frame went out: this lease is gone either
  // way, and a subscriber left believing otherwise refuses the next acquire.
  hub.store.notifyHijackChanged(workerId, { enabled: false });
  hub.store.metric("hijack_releases_total");
  await hub.appendEvent(workerId, "hijack_released", { hijack_id: hijackId, owner });
  await hub.router.broadcastHijackState(workerId);
  await hub.pruneIfIdle(workerId);
  return Response.json({ ok: true, worker_id: workerId, hijack_id: hijackId });
}

/** The input modes a session may be put into, for the mode route to check. */
export const INPUT_MODES: ReadonlySet<string> = new Set<InputMode>(["open", "hijack"]);
