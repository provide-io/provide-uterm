//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The tools a model manages a fleet with, as plain calls.
 *
 * Port of `provide.uterm.manager.mcp_tools`. Each is one request to the
 * manager's API, and gives what that answers. The reference does without the
 * API for a manager in its own process, and gives other answers there: a model
 * has no way to know which of the two it is to expect.
 */

import type { HttpMethod } from "../api-routes/index.ts";
import { failureText, type OutboundWay, sendChecked } from "../egress/index.ts";
import type { ToolResult } from "../mcp/index.ts";
import { isRecord } from "./agent.ts";
import { answerRequest } from "./app.ts";
import type { AgentManager } from "./manager.ts";

/** How long a manager has to answer, in seconds. */
const REQUEST_TIMEOUT_S = 20;

/** Asks a manager something. A refusal is an answer too, with a status that says so. */
export type AskManager = (
  method: HttpMethod,
  path: string,
  body?: Readonly<Record<string, unknown>>,
) => Promise<{ status: number; data: unknown }>;

/** Ask `manager`, which is in this process, as somebody who may do everything. */
export function askInProcess(manager: AgentManager): AskManager {
  return async (method, path, body) => {
    // No address is asked: it only makes a URL of the path.
    const request = new Request(new URL(path, "http://manager"), {
      method,
      ...(body !== undefined && { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }),
    });
    const answer = await answerRequest(manager, request);
    return { status: answer.status, data: await answer.json() };
  };
}

/** Where a manager is, and how it is asked. */
export interface ManagerAddress extends OutboundWay {
  /** Without a path. */
  baseUrl: string;
  /** Its operator token, if it has one. */
  token?: string | undefined;
  /** Called once, before the first request: to start the manager, say. */
  onFirstRequest?: (() => Promise<void>) | undefined;
}

/** Ask the manager at an address. */
export function askOverHttp({ baseUrl, token, onFirstRequest, ...way }: ManagerAddress): AskManager {
  let first: Promise<void> | undefined;
  return async (method, path, body) => {
    first ??= onFirstRequest?.();
    await first;
    const { status, body: said } = await sendChecked({
      ...way,
      method,
      url: `${baseUrl}${path}`,
      headers: {
        ...(token && { Authorization: `Bearer ${token}` }),
        ...(body !== undefined && { "Content-Type": "application/json" }),
      },
      ...(body !== undefined && { body: JSON.stringify(body) }),
      timeoutS: REQUEST_TIMEOUT_S,
    }).catch((error: unknown) => {
      throw new Error(failureText(error, baseUrl));
    });
    if (status >= 300 && status < 400) {
      // Not followed, and not where it leads: that is not the manager's to choose.
      return { status, data: { error: `redirect refused: HTTP ${status}` } };
    }
    return { status, data: JSON.parse(said.toString()) };
  };
}

/** What a tool asks, and what it says when the manager does not say why it refused. */
interface Tool {
  method: HttpMethod;
  path: string | ((args: Readonly<Record<string, unknown>>) => string);
  body?: (args: Readonly<Record<string, unknown>>) => Record<string, unknown>;
  failed: string;
}

/** A tool for one agent, whose id becomes one part of the path whatever is in it. */
function ofAgent(method: HttpMethod, action: string, failed: string): Tool {
  return { method, path: ({ agent_id: id }) => `/agent/${encodeURIComponent(String(id))}${action}`, failed };
}

const TOOLS: Readonly<Record<string, Tool>> = {
  swarm_status: { method: "GET", path: "/swarm/status", failed: "Failed to get swarm status" },
  swarm_spawn_batch: {
    method: "POST",
    path: "/swarm/spawn-batch",
    body: ({ config_paths, group_size = 5, group_delay = 12, name_style = "random", name_base = "" }) => ({
      config_paths,
      group_size,
      group_delay,
      name_style,
      name_base,
    }),
    failed: "Failed to spawn batch",
  },
  swarm_pause: { method: "POST", path: "/swarm/pause", failed: "Failed to pause swarm" },
  swarm_resume: { method: "POST", path: "/swarm/resume", failed: "Failed to resume swarm" },
  swarm_kill_all: { method: "POST", path: "/swarm/kill-all", failed: "Failed to kill all" },
  swarm_clear: { method: "POST", path: "/swarm/clear", failed: "Failed to clear swarm" },
  swarm_prune: { method: "POST", path: "/swarm/prune", failed: "Failed to prune" },
  swarm_set_desired: {
    method: "POST",
    path: "/swarm/desired",
    // Without a number there is nothing to set, and nothing is not zero.
    body: ({ count = null }) => ({ count }),
    failed: "Failed to set desired",
  },
  agent_list: {
    method: "GET",
    path: ({ state }) => (state ? `/agents?${new URLSearchParams({ state: String(state) })}` : "/agents"),
    failed: "Failed to list agents",
  },
  agent_status: ofAgent("GET", "/status", "Failed to get status"),
  agent_kill: ofAgent("DELETE", "", "Failed to kill agent"),
  agent_pause: ofAgent("POST", "/pause", "Failed to pause agent"),
  agent_resume: ofAgent("POST", "/resume", "Failed to resume agent"),
  agent_restart: ofAgent("POST", "/restart", "Failed to restart agent"),
  agent_events: ofAgent("GET", "/events", "Failed to get events"),
};

/** The tools, in the order the reference registers them. */
export const MANAGER_TOOL_NAMES: readonly string[] = Object.keys(TOOLS);

/** `status` without the `fields` a game adds to each agent, which make it long. */
function withoutTelemetry(status: ToolResult, fields: ReadonlySet<string>): ToolResult {
  const agents = Array.isArray(status.agents) ? status.agents : [];
  return {
    ...status,
    agents: agents.map((agent) =>
      Object.fromEntries(Object.entries(agent as object).filter(([field]) => !fields.has(field))),
    ),
  };
}

/**
 * Call one of the tools by name.
 *
 * @param telemetryFields What `swarm_status` leaves out of each agent unless `include_telemetry` is set.
 * @throws {Error} For a name nobody registered.
 */
export async function callManagerTool(
  ask: AskManager,
  name: string,
  args: Readonly<Record<string, unknown>>,
  telemetryFields: ReadonlySet<string> = new Set(),
): Promise<ToolResult> {
  if (!Object.hasOwn(TOOLS, name)) {
    throw new Error(`unknown tool: ${name}`);
  }
  const { method, path, body, failed } = TOOLS[name] as Tool;
  let answer: Awaited<ReturnType<AskManager>>;
  try {
    answer = await ask(method, typeof path === "string" ? path : path(args), body?.(args));
  } catch (error) {
    return { error: (error as Error).message };
  }
  const { status, data } = answer;
  const said: ToolResult = isRecord(data) ? data : { value: data };
  if (status < 200 || status > 299) {
    return { error: said.error ?? failed };
  }
  return name === "swarm_status" && args.include_telemetry !== true ? withoutTelemetry(said, telemetryFields) : said;
}
