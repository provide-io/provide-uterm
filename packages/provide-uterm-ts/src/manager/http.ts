//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the routes of the manager have in common. */

import type { HttpMethod } from "../api-routes/index.ts";
import type { Problem } from "./agent.ts";
import type { AgentManager } from "./manager.ts";

/** One request to a route. */
export interface ManagerCall {
  request: Request;
  query: URLSearchParams;
  /** The part of the path that names an agent, decoded. Empty for a route without one. */
  agentId: string;
}

/** A route of the manager. */
export interface ManagerRoute {
  method: HttpMethod;
  /** `{agent_id}` stands for the only part that may vary. */
  template: string;
  handle(manager: AgentManager, call: ManagerCall): Promise<Response> | Response;
}

/** A refusal of the manager's own. */
export function failure(status: number, error: string, more: Record<string, unknown> = {}): Response {
  return Response.json({ error, ...more }, { status });
}

/** The refusal of an agent nobody knows. */
export function unknownAgent(agentId: string, more: Record<string, unknown> = {}): Response {
  return failure(404, `Agent ${agentId} not found`, more);
}

/** The refusal of a body whose fields are not what they have to be, as the reference's framework puts it. */
export function invalidBody(body: Readonly<Record<string, unknown>>, problems: readonly Problem[]): Response {
  const detail = problems.map(({ type, loc, msg }) => ({
    type,
    loc: ["body", ...loc],
    msg,
    input: type === "missing" ? body : at(body, loc),
  }));
  return Response.json({ detail }, { status: 422 });
}

/** What is at `loc`, where something was found that is not what it has to be. */
function at(body: unknown, loc: readonly (string | number)[]): unknown {
  return loc.reduce((value, part) => (value as Record<string | number, unknown>)[part], body);
}
