//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { AuthorizablePrincipal } from "../server/authorization.ts";
import { type OutputCapture, openOutputCapture } from "./collector.ts";
import { type ApprovalIdentity, FanOutController, type FanOutControllerHub, type SendOptions } from "./controller.ts";
import { type FanOutResult, fanOutGroup, InMemoryFanOutStore } from "./models.ts";
import { createFanoutRoutes, type FanoutRoutesController } from "./routes.ts";

/**
 * The response budget for scenarios that do not ask for one.
 *
 * Nineteen of the twenty scenarios test authorization semantics; only
 * `total_response_deadline` tests the deadline, and it names its own 20ms. So
 * this number is incidental to every scenario that inherits it, and it has to
 * be far enough out that the clock never decides one.
 *
 * It was 100ms in all four ports. A member whose budget expires is reported in
 * `failed_members` by design, and under load the C# port reached that state on
 * a member that was authorized and delivered to, reporting `[w1, w2]` where
 * the contract says `[w2]`. Reproduced exactly by shrinking the number there:
 * 40ms passes, 30ms and 20ms produce that failure verbatim. The default moves
 * in every port rather than only the one that failed first.
 *
 * Costs nothing: a collect returns once output has been quiet for quiesceMs,
 * not when the budget runs out.
 */
const DEFAULT_MAX_RESPONSE_MS = 5_000;

interface ActorInput {
  subject: string;
  authenticated: boolean;
  roles: string[];
}

interface GroupInput {
  id: string;
  creator: string;
  members: string[];
  grants: string[];
  allow_unknown_members: boolean;
}

interface ScenarioInput {
  surface: "rest" | "rest_release" | "controller" | "store";
  operation: string;
  actor: ActorInput;
  group: GroupInput;
  visibility: {
    readable_members: string[];
    /** The sessions the routes' registry knows. Absent means the readable ones. */
    registered_members?: string[];
    /** What the controller's own authorizer sees. Absent means the readable ones. */
    controller_readable_members?: string[];
    revoke_before_send: string[];
  };
  policy: { action: "allow" | "deny" | "hold_release" };
  workers: {
    accepted_members: string[];
    immediate_output: Record<string, string>;
    continuous_output?: boolean;
  };
  command: string;
  omit_authorizers?: boolean;
  mutation_member?: string;
  concurrent_grants?: string[];
  max_response_ms?: number;
}

interface Scenario {
  id: string;
  input: ScenarioInput;
  expected: Record<string, unknown>;
  backends: {
    typescript: { status: string; expected: Record<string, unknown> };
  } & Record<string, { status: string; expected: Record<string, unknown> }>;
}

interface Contract {
  scenarios: Scenario[];
}

interface Observation {
  id: string;
  status: string;
  status_code: number;
  error: string | null;
  approval_required: boolean;
  approval_id: string | null;
  command: string;
  delivered_workers: string[];
  observer_notifications: string[];
  failed_members: string[];
  output: Record<string, string>;
}

const contractPath =
  process.env.FANOUT_SECURITY_SCENARIO_CONTRACT ??
  resolve(import.meta.dirname, "../../../../spec/fanout_security_scenarios.json");
const outputPath = process.env.FANOUT_SECURITY_SCENARIO_OUTPUT;

class ScenarioHub implements FanOutControllerHub {
  readonly delivered: string[] = [];
  readonly observers: string[] = [];
  readonly buffers = new Map<string, string[]>();
  readonly approvals: Record<string, unknown>[] = [];
  private readonly accepted: Set<string>;
  private readonly immediate: Record<string, string>;
  private readonly continuous: boolean;
  #nextApprovalRevision = 0;

  constructor(accepted: Set<string>, immediate: Record<string, string>, continuous: boolean) {
    this.accepted = accepted;
    this.immediate = immediate;
    this.continuous = continuous;
  }

  async sendWorker(workerId: string): Promise<boolean> {
    if (!this.accepted.has(workerId)) return false;
    this.delivered.push(workerId);
    this.buffers.get(workerId)?.push(this.immediate[workerId] ?? "ok");
    return true;
  }

  async broadcast(workerId: string, message: Record<string, unknown>): Promise<void> {
    if (message.type === "fanout_input") this.observers.push(workerId);
  }

  async appendEvent(): Promise<void> {}

  async readableOutput(_workerId: string, output: string): Promise<string> {
    return output;
  }

  addApproval(request: Record<string, unknown>): ApprovalIdentity | undefined {
    const id = String(request.id);
    if (this.approvals.some((approval) => approval.id === id)) return undefined;
    const revision = ++this.#nextApprovalRevision;
    this.approvals.push({ ...request, revision });
    return { id, revision };
  }

  /**
   * A capture over the real collector, driven by a real clock.
   *
   * A stub that returned the buffer and a made-up elapsed time could not
   * express the one behavior `total_response_deadline` is about, because the
   * budget was never consulted. Here the member either says its piece and
   * falls quiet, or -- when the fixture asks for continuous output -- never
   * stops, and the collect can then only end at `max_response_ms` with more
   * still to come.
   */
  async openOutputCapture(workerId: string): Promise<OutputCapture> {
    const buffer: string[] = [];
    this.buffers.set(workerId, buffer);
    const continuous = this.continuous;
    const capture = await openOutputCapture({
      subscribe: async () => ({
        async next(): Promise<Record<string, unknown> | undefined> {
          const text = buffer.shift();
          if (text !== undefined) {
            return { type: "term", data: { data: text } };
          }
          if (!continuous) {
            return undefined;
          }
          // Yield to the event loop rather than spinning: the budget is spent
          // in real time, and a microtask loop would starve everything else
          // running in the same process for its whole duration.
          await new Promise((resolve) => setTimeout(resolve, 0));
          return { type: "term", data: { data: "still going" } };
        },
        pending: () => (buffer.length > 0 || continuous ? 1 : 0),
        close: async () => {},
      }),
    });
    if (capture === undefined) {
      throw new Error("a capture that subscribes is never undefined");
    }
    return capture;
  }
}

function actor(input: ActorInput): AuthorizablePrincipal | undefined {
  if (!input.authenticated) return undefined;
  return {
    subject_id: input.subject,
    roles: new Set(input.roles),
    scopes: new Set<string>(),
  };
}

function canonicalRouteError(status: number, body: unknown): string | null {
  if (status < 400) return null;
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const message = String(record.error ?? record.detail ?? "");
  if (status === 401) return "authentication_required";
  if (message.includes("admin")) return "global_admin_required";
  if (message.includes("unknown fan-out")) return "unknown_member";
  if (message.includes("no read access")) return "member_read_forbidden";
  if (message.includes("authorization")) return "authorization_unavailable";
  return message || "request_failed";
}

function base(scenario: Scenario, statusCode: number, command: string, error: string | null): Observation {
  return {
    id: scenario.id,
    status: scenario.backends.typescript.status,
    status_code: statusCode,
    error,
    approval_required: false,
    approval_id: null,
    command,
    delivered_workers: [],
    observer_notifications: [],
    failed_members: [],
    output: {},
  };
}

function fromResult(scenario: Scenario, result: FanOutResult, hub: ScenarioHub, statusCode = 200): Observation {
  return {
    ...base(scenario, statusCode, result.command, result.error),
    approval_required: result.approvalRequired,
    approval_id: result.approvalId === null ? null : "approval",
    delivered_workers: [...hub.delivered],
    observer_notifications: [...hub.observers],
    failed_members: [...result.failedSessions],
    output: Object.fromEntries(
      result.results.flatMap((entry) =>
        entry.ok && entry.outputDelta !== undefined ? [[entry.workerId, entry.outputDelta]] : [],
      ),
    ),
  };
}

async function buildController(input: ScenarioInput): Promise<{ controller: FanOutController; hub: ScenarioHub }> {
  // A fixture may give the controller a wider view than the server has, to
  // prove that admission still follows the server's answer.
  const readable = new Set(input.visibility.controller_readable_members ?? input.visibility.readable_members);
  for (const revoked of input.visibility.revoke_before_send) readable.delete(revoked);
  const hub = new ScenarioHub(
    new Set(input.workers.accepted_members),
    input.workers.immediate_output,
    input.workers.continuous_output === true,
  );
  const policy = input.policy.action;
  const controller = new FanOutController({
    hub,
    now: () => 1,
    newId: () => "approval",
    allowUnknownMembers: input.group.allow_unknown_members,
    ...(input.omit_authorizers === true
      ? {}
      : {
          isGlobalAdmin: async (principal) =>
            principal.roles.has("admin") && (principal.admin_session_scope ?? null) === null,
          resolveSession: async (workerId) => ({ workerId }),
          canReadSession: async (_principal, definition) => readable.has((definition as { workerId: string }).workerId),
        }),
    ...(policy === "allow"
      ? {}
      : {
          policyGate: {
            interceptFanout: async () =>
              policy === "deny" ? { action: "deny" as const, reason: "policy_denied" } : { action: "hold" as const },
          },
        }),
  });
  const group = fanOutGroup({
    groupId: input.group.id,
    name: "fixture-group",
    workerIds: [...input.group.members],
    createdBy: input.group.creator,
    createdAt: 1,
    grants: [...input.group.grants],
    maxResponseMs: input.max_response_ms ?? DEFAULT_MAX_RESPONSE_MS,
    quiesceMs: 1,
  });
  await controller.createGroup(group, input.group.creator);
  return { controller, hub };
}

/**
 * The members the routes' session registry knows about.
 *
 * A readable session must exist to be readable, so the visible set is the
 * floor; a fixture naming `registered_members` adds the sessions that exist
 * without being readable, which is what separates an unknown member from a
 * forbidden one.
 */
function registeredMembers(input: ScenarioInput): Set<string> {
  const registered = new Set(input.visibility.registered_members ?? input.visibility.readable_members);
  for (const workerId of input.visibility.readable_members) registered.add(workerId);
  return registered;
}

async function executeRest(scenario: Scenario): Promise<Observation> {
  const input = scenario.input;
  const built = await buildController(input);
  const definitions = registeredMembers(input);
  // The route reads access off the same authorizer the rest of the server
  // does, so the fixture's visible set has to answer there too — otherwise a
  // registered member is readable purely because the actor is an admin.
  const readable = new Set(input.visibility.readable_members);
  for (const revoked of input.visibility.revoke_before_send) readable.delete(revoked);
  const routes = createFanoutRoutes({
    controller: routeController(built.controller),
    registry: {
      getDefinition: async (workerId) => (definitions.has(workerId) ? { workerId } : undefined),
    },
    authz: {
      isAdmin: async (principal) => principal.roles.has("admin") && (principal.admin_session_scope ?? null) === null,
      canReadSession: async (_principal, definition) => readable.has((definition as { workerId: string }).workerId),
    },
    now: () => 1,
    newId: () => input.group.id,
  });
  const requestActor = actor(input.actor);
  if (input.operation === "create") {
    const response = await routes.createGroup({
      principal: requestActor,
      body: { name: "fixture-group", worker_ids: input.group.members },
    });
    return base(scenario, response.status, input.command, canonicalRouteError(response.status, response.body));
  }
  const response = await routes.sendToGroup(
    {
      principal: requestActor,
      body: { data: input.command, max_response_ms: input.max_response_ms },
    },
    input.group.id,
  );
  const body =
    typeof response.body === "object" && response.body !== null ? (response.body as Record<string, unknown>) : {};
  if (response.status !== 200 || body.results === undefined) {
    return base(scenario, response.status, input.command, canonicalRouteError(response.status, response.body));
  }
  const held: FanOutResult = {
    groupId: String(body.group_id),
    sendId: String(body.send_id),
    command: String(body.command),
    sentAt: Number(body.sent_at),
    results: [],
    divergentSessions: [],
    failedSessions: Array.isArray(body.failed_sessions) ? (body.failed_sessions as string[]) : [],
    error: body.error === null ? null : String(body.error),
    approvalRequired: Boolean(body.approval_required),
    approvalId: body.approval_id === null ? null : String(body.approval_id),
  };
  if (input.surface === "rest_release" && held.approvalId !== null) {
    const revision = Number(built.hub.approvals.find((approval) => approval.id === held.approvalId)?.revision);
    const released = await built.controller.releaseApprovedCommand(held.approvalId, revision);
    expect(released).toBeDefined();
    const observation = fromResult(scenario, released as FanOutResult, built.hub, response.status);
    observation.approval_required = held.approvalRequired;
    observation.approval_id = "approval";
    return observation;
  }
  const observation = fromResult(scenario, held, built.hub, response.status);
  observation.error = held.error;
  return observation;
}

async function executeController(scenario: Scenario): Promise<Observation> {
  const input = scenario.input;
  const built = await buildController(input);
  const result = await built.controller.send(
    input.group.id,
    input.command,
    actor(input.actor),
    sendOptions(input.max_response_ms),
  );
  const status = result.error?.includes("authorization") ? 403 : 200;
  const observation = fromResult(scenario, result, built.hub, status);
  if (result.error?.includes("authorization")) observation.error = "authorization_unavailable";
  return observation;
}

async function executeStore(scenario: Scenario): Promise<Observation> {
  const input = scenario.input;
  const store = new InMemoryFanOutStore();
  const original = fanOutGroup({
    groupId: input.group.id,
    name: "fixture-group",
    workerIds: [...input.group.members],
    createdBy: input.group.creator,
    createdAt: 1,
    grants: [...input.group.grants],
  });
  await store.save(original);
  if (input.operation === "store_atomic_update") {
    const grants = input.concurrent_grants ?? [];
    await Promise.all(grants.map((grant) => store.grantAccess(input.group.id, grant, input.group.creator)));
    const persisted = await store.get(input.group.id);
    expect(persisted?.grants.sort()).toStrictEqual([...input.group.grants, ...grants].sort());
    return base(scenario, 200, input.command, null);
  }
  const mutation = input.mutation_member;
  if (mutation === undefined) throw new Error(`${scenario.id}: store isolation needs mutation_member`);
  original.workerIds.push(mutation);
  original.createdBy = "mutated-creator";
  original.grants.push("mutated-grant");
  const fetched = await store.get(input.group.id);
  expect(fetched?.workerIds).toStrictEqual(input.group.members);
  expect(fetched?.createdBy).toBe(input.group.creator);
  expect(fetched?.grants).toStrictEqual(input.group.grants);
  fetched?.workerIds.push(mutation);
  fetched?.grants.push("mutated-read");
  const listed = await store.listForPrincipal(input.group.creator);
  expect(listed).toHaveLength(1);
  if (listed[0] !== undefined) {
    listed[0].createdBy = "mutated-list";
    listed[0].workerIds.push(mutation);
  }
  expect(await store.get(input.group.id)).toMatchObject({
    workerIds: input.group.members,
    createdBy: input.group.creator,
    grants: input.group.grants,
  });
  return base(scenario, 200, input.command, null);
}

function sendOptions(maxResponseMs: number | undefined): SendOptions {
  return maxResponseMs === undefined ? {} : { maxResponseMs };
}

function routeController(controller: FanOutController): FanoutRoutesController {
  return {
    // Read through rather than copied: a fixture that omits the authorizers
    // has to reach the routes as a controller that cannot judge access.
    get authorizationReady() {
      return controller.authorizationReady;
    },
    get allowUnknownMembers() {
      return controller.allowUnknownMembers;
    },
    createGroup: (group, principal) => controller.createGroup(group, principal),
    listGroups: (principal) => controller.listGroups(principal),
    getGroup: (groupId, principal) => controller.getGroup(groupId, principal),
    deleteGroup: (groupId, principal) => controller.deleteGroup(groupId, principal),
    grantAccess: (groupId, grantee, principal) => controller.grantAccess(groupId, grantee, principal),
    send: (groupId, data, principal, options) =>
      controller.send(groupId, data, principal, {
        ...(options.quiesceMs === undefined ? {} : { quiesceMs: options.quiesceMs }),
        ...(options.maxResponseMs === undefined ? {} : { maxResponseMs: options.maxResponseMs }),
      }),
  };
}

async function executeScenario(scenario: Scenario): Promise<Observation> {
  if (scenario.input.surface === "rest" || scenario.input.surface === "rest_release") {
    return executeRest(scenario);
  }
  if (scenario.input.surface === "controller") return executeController(scenario);
  if (scenario.input.surface === "store") return executeStore(scenario);
  throw new Error(`TypeScript component does not serve surface ${scenario.input.surface}`);
}

describe("shared fan-out security scenarios", () => {
  it("interprets every applicable scenario input through real component surfaces", async () => {
    const contract = JSON.parse(readFileSync(contractPath, "utf8")) as Contract;
    const applicable = contract.scenarios.filter((scenario) => scenario.backends.typescript.status !== "unserved");
    const observations: Observation[] = [];
    for (const scenario of applicable) observations.push(await executeScenario(scenario));
    expect(observations.map((item) => item.id).sort()).toStrictEqual(applicable.map((item) => item.id).sort());
    if (outputPath === undefined) {
      for (const [index, scenario] of applicable.entries()) {
        const expected = {
          ...scenario.expected,
          ...scenario.backends.typescript.expected,
        };
        const observation = observations[index] as unknown as Record<string, unknown>;
        for (const [field, value] of Object.entries(expected)) {
          expect(observation[field], `${scenario.id}.${field}`).toStrictEqual(value);
        }
      }
    }
    if (outputPath !== undefined) writeFileSync(outputPath, `${JSON.stringify(observations, null, 2)}\n`, "utf8");
  });
});
