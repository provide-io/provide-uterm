//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes of the fleet as a whole.
 *
 * Port of `provide.uterm.manager.routes.status` and of the swarm half of
 * `provide.uterm.manager.routes.spawn`.
 */

import { pyInt } from "../pycompat/index.ts";
import { lastQueryValue, QueryReader, validationFailure } from "../server/query-params.ts";
import { jsonObject } from "../server/request-body.ts";
import { coerceFloat, coerceInt, MESSAGES } from "../serverconfig/schema.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Problem } from "./agent.ts";
import { MAX_WAIT_S } from "./config.ts";
import { failure, invalidBody, type ManagerCall, type ManagerRoute } from "./http.ts";
import type { Batch } from "./launcher.ts";
import type { AgentManager } from "./manager.ts";
import type { ConfigPathRejectedError } from "./sandbox.ts";

/** What a caller is told of an agent that did not start. Why it did not names paths, and is in the log. */
export const SPAWN_FAILED_MESSAGE = "agent spawn failed; the manager log has the cause";

/** The least a whole number may be that has no bound of its own. */
const ANY = { ge: Number.MIN_SAFE_INTEGER };

/** The refusal of a query without the parameter `name`. */
export function missingParameter(name: string): Response {
  return Response.json(
    { detail: [{ type: "missing", loc: ["query", name], msg: MESSAGES.missing, input: null }] },
    { status: 422 },
  );
}

/** What `make` makes of the whole number `name`, or the refusal when it is none. */
function withNumber(
  { query }: ManagerCall,
  name: string,
  usual: number,
  make: (value: number) => Record<string, unknown>,
): Response {
  const reader = new QueryReader(query);
  const value = reader.int(name, usual, ANY);
  return reader.errors.length > 0 ? validationFailure(reader.errors) : Response.json(make(value));
}

/**
 * `path` as it is to be started from, or the refusal.
 *
 * @throws What is wrong besides.
 */
function configPath(manager: AgentManager, path: string): string | Response {
  try {
    return manager.checkedConfigPath(path);
  } catch (error) {
    const { publicMessage } = error as ConfigPathRejectedError;
    manager.fleet.logger.warn({ error: diagnosticCode(error) }, "config_path_rejected");
    return failure(400, publicMessage);
  }
}

async function spawn(manager: AgentManager, { query }: ManagerCall): Promise<Response> {
  const asked = lastQueryValue(query, "config_path");
  if (asked === null) {
    return missingParameter("config_path");
  }
  const path = configPath(manager, asked);
  if (path instanceof Response) {
    return path;
  }
  const { launcher } = manager;
  const agentId = lastQueryValue(query, "agent_id") || launcher.allocateId();
  try {
    return Response.json({ agent_id: agentId, pid: await launcher.start(path, agentId) });
  } catch {
    return failure(400, SPAWN_FAILED_MESSAGE);
  }
}

/** What a request for several agents asks for, before the paths are looked at. */
function readBatch(body: Readonly<Record<string, unknown>>): Batch | Problem[] {
  const {
    config_paths: paths,
    group_size = 1,
    group_delay = 12,
    name_style: style = "random",
    name_base: base = "",
  } = body;
  const problems: Problem[] = [];
  const wrong = (type: string, msg: string | undefined, ...loc: (string | number)[]) => {
    problems.push({ type, loc, msg: msg as string });
  };
  if (paths === undefined) {
    wrong("missing", MESSAGES.missing, "config_paths");
  } else if (!Array.isArray(paths)) {
    wrong("list_type", MESSAGES.list_type, "config_paths");
  } else if (paths.length === 0) {
    wrong("too_short", "List should have at least 1 item after validation, not 0", "config_paths");
  } else {
    for (const [index, path] of paths.entries()) {
      if (typeof path !== "string") {
        wrong("string_type", MESSAGES.string_type, "config_paths", index);
      }
    }
  }
  const size = coerceInt(group_size);
  if ("error" in size) {
    wrong(size.error, MESSAGES[size.error], "group_size");
  } else if ((size.value as number) <= 0) {
    wrong("greater_than", "Input should be greater than 0", "group_size");
  }
  const delay = coerceFloat(group_delay);
  if ("error" in delay) {
    wrong(delay.error, MESSAGES[delay.error], "group_delay");
  } else if ((delay.value as number) < 0) {
    wrong("greater_than_equal", "Input should be greater than or equal to 0", "group_delay");
  } else if ((delay.value as number) > MAX_WAIT_S) {
    wrong("less_than_equal", `Input should be less than or equal to ${MAX_WAIT_S}`, "group_delay");
  }
  for (const [name, value] of Object.entries({ name_style: style, name_base: base })) {
    if (typeof value !== "string") {
      wrong("string_type", MESSAGES.string_type, name);
    }
  }
  return problems.length > 0
    ? problems
    : {
        configPaths: paths as string[],
        groupSize: (size as { value: number }).value,
        groupDelayS: (delay as { value: number }).value,
        naming: { style: style as string, base: base as string },
      };
}

/** Start a batch whose paths were looked at, and tell what is to come of it. */
async function beginBatch({ launcher }: AgentManager, batch: Batch): Promise<Record<string, unknown>> {
  const total = batch.configPaths.length;
  const groups = Math.ceil(total / batch.groupSize);
  await launcher.startBatch(batch);
  launcher.setDesired(total);
  return {
    status: "spawning",
    total_agents: total,
    group_size: batch.groupSize,
    group_delay: batch.groupDelayS,
    total_groups: groups,
    estimated_time_seconds: (groups - 1) * batch.groupDelayS,
    desired_agents: total,
  };
}

async function spawnBatch(manager: AgentManager, { request }: ManagerCall): Promise<Response> {
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const batch = readBatch(body);
  if (Array.isArray(batch)) {
    return invalidBody(body, batch);
  }
  // Told now: those there is no room for would only be missing later.
  const most = manager.config.max_agents;
  if (batch.configPaths.length > most) {
    return failure(422, `config_paths must not exceed max agents (${most})`);
  }
  const configPaths: string[] = [];
  for (const asked of batch.configPaths) {
    const path = configPath(manager, asked);
    if (path instanceof Response) {
      return path;
    }
    configPaths.push(path);
  }
  return Response.json(await beginBatch(manager, { ...batch, configPaths }));
}

async function setDesired(manager: AgentManager, { request }: ManagerCall): Promise<Response> {
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const count = pyInt(Object.hasOwn(body, "count") ? body.count : 0);
  if (count === undefined) {
    return failure(400, "count must be an integer");
  }
  if (count < 0) {
    return failure(400, "count must be >= 0");
  }
  const most = manager.config.max_agents;
  if (count > most) {
    return failure(400, `count must be <= max agents (${most})`);
  }
  manager.launcher.setDesired(count);
  manager.fleet.announce();
  return Response.json({ desired_agents: count });
}

async function setBustRespawn({ fleet }: AgentManager, { request }: ManagerCall): Promise<Response> {
  const body = await jsonObject(request);
  if (body instanceof Response) {
    return body;
  }
  const { enabled = !fleet.bustRespawn } = body;
  if (typeof enabled !== "boolean") {
    return invalidBody(body, [{ type: "bool_type", loc: ["enabled"], msg: MESSAGES.bool_type as string }]);
  }
  fleet.bustRespawn = enabled;
  fleet.announce();
  return Response.json({ bust_respawn: enabled });
}

/** What is asked of the fleet as a whole. */
export const FLEET_ROUTES: readonly ManagerRoute[] = [
  { method: "GET", template: "/health", handle: () => Response.json({ status: "ok" }) },
  { method: "GET", template: "/swarm/status", handle: ({ fleet }) => Response.json(fleet.status()) },
  {
    method: "GET",
    template: "/swarm/timeseries/info",
    handle: ({ fleet }) => Response.json(fleet.samples.getInfo()),
  },
  {
    method: "GET",
    template: "/swarm/timeseries/recent",
    handle: ({ fleet: { samples } }, call) =>
      withNumber(call, "limit", 200, (limit) => ({ rows: samples.getRecent(limit), info: samples.getInfo() })),
  },
  {
    method: "GET",
    template: "/swarm/timeseries/summary",
    handle: ({ fleet }, call) => withNumber(call, "window_minutes", 120, (minutes) => fleet.summary(minutes)),
  },
  { method: "POST", template: "/swarm/spawn", handle: spawn },
  { method: "POST", template: "/swarm/spawn-batch", handle: spawnBatch },
  { method: "POST", template: "/swarm/desired", handle: setDesired },
  { method: "POST", template: "/swarm/bust-respawn", handle: setBustRespawn },
  {
    method: "POST",
    template: "/swarm/kill-all",
    handle: async ({ launcher }) => Response.json(await launcher.killAll()),
  },
  { method: "POST", template: "/swarm/clear", handle: async ({ launcher }) => Response.json(await launcher.clear()) },
  { method: "POST", template: "/swarm/prune", handle: async ({ launcher }) => Response.json(await launcher.prune()) },
  { method: "POST", template: "/swarm/pause", handle: ({ fleet }) => Response.json(fleet.pause()) },
  { method: "POST", template: "/swarm/resume", handle: ({ fleet }) => Response.json(fleet.resume()) },
];
