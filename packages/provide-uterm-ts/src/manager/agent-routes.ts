//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes of one agent: what a worker says of itself, and what it is told.
 *
 * Port of `provide.uterm.manager.routes.agent_ops`, of
 * `provide.uterm.manager.routes.agent_update` and of the agent half of
 * `provide.uterm.manager.routes.spawn`.
 */

import { pyRepr, pyStr } from "../pycompat/index.ts";
import { malformedId } from "../server/feature.ts";
import { lastQueryValue } from "../server/query-params.ts";
import { jsonObject, wholeNumber } from "../server/request-body.ts";
import { coerceBool, MESSAGES } from "../serverconfig/schema.ts";
import {
  type AgentStatus,
  newAgent,
  OPERATOR_FIELDS,
  REGISTER_FIELDS,
  REPORT_FIELDS,
  readFields,
  TERMINAL_STATES,
} from "./agent.ts";
import { acknowledgeCommand, cancelCommand, queueCommand, waitingCommand } from "./commands.ts";
import { missingParameter } from "./fleet-routes.ts";
import { failure, invalidBody, type ManagerCall, type ManagerRoute, unknownAgent } from "./http.ts";
import type { AgentManager } from "./manager.ts";

/** The most that is kept of an agent: a worker adds to it with each registration. */
const MAX_AGENT_CHARS = 1024 * 1024;

/** The most events one answer has. */
const MAX_EVENTS = 50;

/** The highest process id there may be. */
const MAX_PID = 2 ** 31 - 1;

/** Whether an operator can take over the session of an agent. */
function isInteractive({ session_id: sessionId, config }: AgentStatus): boolean {
  return Boolean(sessionId) && Boolean(config?.startsWith("mcp://"));
}

function list({ fleet }: AgentManager, { query }: ManagerCall): Response {
  const state = lastQueryValue(query, "state");
  const asked = lastQueryValue(query, "interactive_only") ?? "false";
  const interactiveOnly = coerceBool(asked);
  if ("error" in interactiveOnly) {
    const { error: type } = interactiveOnly;
    const detail = [{ type, loc: ["query", "interactive_only"], msg: MESSAGES[type], input: asked }];
    return Response.json({ detail }, { status: 422 });
  }
  const agents = [...fleet.agents.values()]
    .filter((agent) => state === null || agent.state === state)
    .map((agent) => ({ ...agent, interactive: isInteractive(agent) }))
    .filter(({ interactive }) => interactive || !interactiveOnly.value)
    .sort((a, b) => b.last_update_time - a.last_update_time || (a.agent_id < b.agent_id ? 1 : -1));
  return Response.json({ total: agents.length, agents });
}

/** A route of an agent there is. */
function ofAgent(
  method: ManagerRoute["method"],
  action: string,
  handle: (manager: AgentManager, agent: AgentStatus, call: ManagerCall) => Promise<Response> | Response,
  missing: Record<string, unknown> = {},
): ManagerRoute {
  return {
    method,
    template: `/agent/{agent_id}${action}`,
    handle: (manager, call) => {
      const agent = manager.fleet.agents.get(call.agentId);
      return agent === undefined ? unknownAgent(call.agentId, missing) : handle(manager, agent, call);
    },
  };
}

/** What came of an operator's action. */
function acted(
  { agent_id, state }: Pick<AgentStatus, "agent_id" | "state">,
  action: string,
  source: "local_runtime" | "manager" | "worker_queue",
  result: Record<string, unknown>,
  { applied = true, queued = false }: { applied?: boolean; queued?: boolean } = {},
): Response {
  return Response.json({ agent_id, action, source, applied, queued, result, state });
}

/**
 * Have an agent do something: at once when it runs in this process, and else
 * when its worker reports the next time.
 *
 * @param shown What the answer repeats of what was asked.
 */
async function tell(
  { fleet }: AgentManager,
  agent: AgentStatus,
  action: string,
  payload: Record<string, unknown>,
  shown: Record<string, unknown>,
): Promise<Response> {
  const { localAgents } = fleet.options;
  const local = localAgents?.resolve(agent);
  if (localAgents === undefined || local === undefined) {
    const queued_command = queueCommand(agent, action, payload, fleet.now());
    fleet.announce();
    return acted(agent, action, "worker_queue", { ...shown, queued_command }, { applied: false, queued: true });
  }
  const result = await localAgents.dispatch(local, action, payload);
  if ("error" in result) {
    return failure(400, pyStr(result.error));
  }
  if (action === "restart") {
    agent.state = "running";
  }
  fleet.announce();
  return acted(agent, action, "local_runtime", { ...shown, ...result });
}

function setPaused(action: "pause" | "resume"): ManagerRoute {
  const paused = action === "pause";
  return ofAgent("POST", `/${action}`, (manager, agent) => {
    agent.paused = paused;
    return tell(manager, agent, action, {}, { paused });
  });
}

function restart(manager: AgentManager, agent: AgentStatus): Promise<Response> {
  agent.paused = false;
  if (manager.fleet.options.localAgents?.resolve(agent) === undefined) {
    // The worker ends when it is told to. That it comes back is seen to here.
    manager.launcher.restart(agent);
  }
  return tell(manager, agent, "restart", {}, {});
}

async function setDirective(manager: AgentManager, agent: AgentStatus, { request }: ManagerCall): Promise<Response> {
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const turns = wholeNumber(body, "turns") ?? 0;
  if (turns instanceof Response) {
    return turns;
  }
  const payload = { directive: body.directive ? pyStr(body.directive) : "", turns };
  return tell(manager, agent, "set_directive", payload, payload);
}

function cancel({ fleet }: AgentManager, agent: AgentStatus): Response {
  const cancelled = cancelCommand(agent, fleet.now());
  if (cancelled === undefined) {
    const result = { cancelled: false, reason: "no_pending_command" };
    return acted(agent, "cancel_command", "manager", result, { applied: false });
  }
  fleet.announce();
  return acted(agent, "cancel_command", "manager", { cancelled: true, cancelled_command: cancelled });
}

async function remove({ fleet, launcher }: AgentManager, agent: AgentStatus): Promise<Response> {
  const { agent_id: id } = agent;
  const isRunning = launcher.isComing(id) || (fleet.processes.has(id) && !TERMINAL_STATES.has(agent.state));
  if (isRunning) {
    await launcher.kill(id);
    fleet.desiredAgents = Math.max(0, fleet.desiredAgents - 1);
  } else {
    // A worker may say that it has finished before its process has.
    await launcher.stop(id);
    launcher.forget(id);
    fleet.announce();
  }
  const result = { [isRunning ? "killed" : "removed"]: id, desired_agents: fleet.desiredAgents };
  return acted({ agent_id: id, state: "removed" }, "remove", "manager", result);
}

function status({ fleet }: AgentManager, agent: AgentStatus): Response {
  const { localAgents } = fleet.options;
  const local_runtime = localAgents?.describe?.(localAgents.resolve(agent));
  // JSON leaves out what is undefined.
  return Response.json({ ...agent, local_runtime });
}

function details({ fleet }: AgentManager, agent: AgentStatus): Response {
  const { localAgents } = fleet.options;
  return Response.json(localAgents?.details(agent, localAgents.resolve(agent)) ?? agent);
}

/** What happened to an agent of late, the last first. */
function events(_manager: AgentManager, agent: AgentStatus): Response {
  const { error_timestamp: errorTime, error_type, error_message, last_update_time: heardOf, state } = agent;
  const happened: { timestamp: number; [more: string]: unknown }[] = agent.recent_actions.map((action) => ({
    timestamp: Number(action.time) || 0,
    type: "action",
    action: action.action ?? "UNKNOWN",
    sector: action.sector ?? null,
    result: action.result ?? null,
    details: action.details ?? null,
  }));
  if (errorTime) {
    happened.push({ timestamp: errorTime, type: "error", error_type, error_message, state });
  }
  if (heardOf > 0 && agent.recent_actions.length === 0) {
    happened.push({ timestamp: heardOf, type: "status_update", state });
  }
  happened.sort((a, b) => b.timestamp - a.timestamp);
  return Response.json({ agent_id: agent.agent_id, state, events: happened.slice(0, MAX_EVENTS) });
}

function sessionData({ fleet }: AgentManager, { agentId }: ManagerCall): Response {
  const { loadIdentity } = fleet.options;
  if (loadIdentity === undefined) {
    return failure(503, "Identity store not configured");
  }
  // Whoever keeps them may well do so in files.
  const malformed = malformedId(agentId);
  if (malformed !== undefined) {
    return malformed;
  }
  const record = loadIdentity(agentId);
  return record === undefined ? failure(404, `No persisted session data for ${agentId}`) : Response.json(record);
}

/** What a worker sent about its agent, or the refusal. */
async function selfReport({ request, agentId }: ManagerCall): Promise<Record<string, unknown> | Response> {
  return malformedId(agentId) ?? jsonObject(request);
}

/** The refusal of an agent more than there may be. */
function noRoom({ config }: AgentManager): Response {
  return failure(429, `Max agents (${config.max_agents}) reached`);
}

async function register(manager: AgentManager, call: ManagerCall): Promise<Response> {
  const body = await selfReport(call);
  if (body instanceof Response) {
    return body;
  }
  const { agentId } = call;
  const { fleet } = manager;
  const refused = Object.keys(OPERATOR_FIELDS).filter((name) => Object.hasOwn(body, name));
  if (refused.length > 0) {
    // Not left out in silence: a worker has no reason to send one.
    const names = refused.map(pyRepr).join(", ");
    return failure(422, `register may not set operator-authority fields: [${names}]`);
  }
  const known = fleet.agents.get(agentId);
  if (known === undefined && fleet.isFull) {
    return noRoom(manager);
  }
  const { session_id: given, ...rest } = body;
  const read = readFields(given ? body : rest, REGISTER_FIELDS);
  if ("problems" in read) {
    return failure(422, "invalid agent status", { detail: read.problems });
  }
  const agent = newAgent(agentId, {
    ...known,
    ...read.data,
    agent_id: agentId,
    session_id: (read.data.session_id as string | undefined) ?? known?.session_id ?? agentId,
    last_update_time: fleet.now(),
  });
  if (JSON.stringify(agent).length > MAX_AGENT_CHARS) {
    return failure(422, "agent status is too large");
  }
  fleet.agents.set(agentId, agent);
  fleet.announce();
  return Response.json({ ok: true, created: known === undefined });
}

/** Whether a report is older than the last that counted. Notes when it is not. */
function isStale(agent: AgentStatus, reportedAt: number): boolean {
  if (reportedAt <= 0) {
    return false;
  }
  if (reportedAt < (agent.status_reported_at ?? 0)) {
    return true;
  }
  agent.status_reported_at = reportedAt;
  return false;
}

/** Take over what a report says. */
function applyReport(agent: AgentStatus, report: Readonly<Record<string, unknown>>): void {
  const { state, recent_actions: actions } = report as Partial<AgentStatus>;
  const pid = (report.pid as number | null | undefined) ?? 0;
  if (pid > 0 && pid <= MAX_PID) {
    agent.pid = pid;
  }
  agent.state = state ?? agent.state;
  agent.recent_actions = actions ?? agent.recent_actions;
  for (const name of [
    "started_at",
    "stopped_at",
    "last_action",
    "last_action_time",
    "error_message",
    "error_type",
    "error_timestamp",
    "exit_reason",
  ]) {
    if (Object.hasOwn(report, name)) {
      agent[name] = report[name];
    }
  }
}

async function update(manager: AgentManager, call: ManagerCall): Promise<Response> {
  const body = await selfReport(call);
  if (body instanceof Response) {
    return body;
  }
  const read = readFields(body, REPORT_FIELDS);
  if ("problems" in read) {
    return invalidBody(body, read.problems);
  }
  const { data: report } = read;
  const { fleet } = manager;
  const { agentId } = call;
  const now = fleet.now();
  const known = fleet.agents.get(agentId);
  if (known === undefined && fleet.isFull) {
    return noRoom(manager);
  }
  const agent = known ?? newAgent(agentId, { pid: 0, state: "running", started_at: now, last_update_time: now });
  fleet.agents.set(agentId, agent);
  const has = (report.last_manager_command_seq as number | null | undefined) ?? 0;
  acknowledgeCommand(agent, has, now);
  if (isStale(agent, (report.reported_at as number | null | undefined) ?? 0)) {
    return Response.json({ ok: true, ignored: "stale_report" });
  }
  applyReport(agent, report);
  fleet.options.applyReport?.(agent, report);
  agent.last_update_time = now;
  fleet.announce();
  const manager_command = waitingCommand(agent, has);
  const paused = agent.paused || fleet.paused;
  return Response.json({ ok: true, paused, ...(manager_command && { manager_command }) });
}

/** What is asked of one agent, or said by it. */
export const AGENT_ROUTES: readonly ManagerRoute[] = [
  { method: "GET", template: "/agents", handle: list },
  { method: "POST", template: "/agent/{agent_id}/status", handle: update },
  { method: "POST", template: "/agent/{agent_id}/register", handle: register },
  { method: "GET", template: "/agent/{agent_id}/session-data", handle: sessionData },
  ofAgent("DELETE", "", remove),
  ofAgent("GET", "/status", status),
  ofAgent("GET", "/details", details),
  ofAgent("GET", "/events", events, { events: [] }),
  ofAgent("POST", "/set-goal", (manager, agent, { query }) => {
    const goal = lastQueryValue(query, "goal");
    return goal === null ? missingParameter("goal") : tell(manager, agent, "set_goal", { goal }, { goal });
  }),
  ofAgent("POST", "/set-directive", setDirective),
  ofAgent("POST", "/cancel-command", cancel),
  setPaused("pause"),
  setPaused("resume"),
  ofAgent("POST", "/restart", restart),
];
