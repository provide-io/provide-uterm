//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { CallToolRequestSchema, type CallToolResult, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import type { HijackTransport } from "../client/hijack-client.ts";
import { readArguments } from "./arguments.ts";
import { authorized, type McpPrincipal } from "./authorization.ts";
import { catalog, describeTool } from "./catalog.ts";
import { callHijackTool, HIJACK_TOOL_NAMES } from "./hijack-tools.ts";
import { callSessionTool } from "./session-tools.ts";
import { toolClient } from "./tool-client.ts";

function failure(text: string): CallToolResult {
  return { resultType: "complete", isError: true, content: [{ type: "text", text }] };
}

/** Connect the returned server to an SDK transport. The HTTP transport
 * supplies credentials for this server's tools. Roles default to viewer. */
export function createMcpServer(transport: HijackTransport, principal?: McpPrincipal): Server {
  const server = new Server({ name: "uterm-mcp", version: "1" }, { capabilities: { tools: {} } });
  const client = toolClient(transport);
  server.setRequestHandler(ListToolsRequestSchema, () => ({ tools: catalog.map(describeTool) }));
  server.setRequestHandler(CallToolRequestSchema, async ({ params }, extra) => {
    const tool = catalog.find((entry) => entry.name === params.name);
    if (!tool) return failure(`Unknown tool: ${params.name}`);
    const args = readArguments(tool, params.arguments ?? {});
    if (typeof args === "string") return failure(args);
    const run = HIJACK_TOOL_NAMES.includes(tool.name) ? callHijackTool : callSessionTool;
    const outcome = await authorized(
      tool.name,
      { getAuthInfo: () => extra.authInfo },
      () => run(client, tool.name, args),
      principal,
    );
    const structuredContent = outcome.allowed ? outcome.result : { ...outcome.denial };
    return {
      resultType: "complete",
      structuredContent,
      content: [{ type: "text" as const, text: JSON.stringify(structuredContent) }],
      isError: false,
    };
  });
  return server;
}
