//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm mcp-config` — print a copy-pasteable `mcpServers` JSON snippet.
 *
 * Port of `provide.uterm.cli.mcp_config`. Generates configuration for Claude
 * Desktop, Cursor, Antigravity, and other MCP hosts pointing at `uterm-mcp`.
 */

import { SERVER_HOST, SERVER_PORT } from "../defaults/index.ts";

/** Default base URL for the provide-uterm server. */
export const DEFAULT_MCP_URL = `http://${SERVER_HOST}:${SERVER_PORT}`;

/** Default role for the MCP client. */
export const DEFAULT_MCP_ROLE = "viewer";

/** Permitted roles for `uterm mcp-config --role`. */
export const MCP_ROLES = ["viewer", "operator", "admin"] as const;

/** A valid MCP role. */
export type McpRole = (typeof MCP_ROLES)[number];

/** Parsed arguments for `uterm mcp-config`. */
export interface McpConfigArgs {
  url: string;
  role: McpRole;
}

/** Shape of the generated `mcpServers` configuration snippet. */
export interface McpConfigPayload {
  mcpServers: {
    uterm: {
      command: "uterm-mcp";
      args: ["--url", string, "--role", McpRole];
    };
  };
}

/** Result of running a CLI command. */
export interface McpConfigCommandResult {
  exitCode: number;
  stdout: string;
  stderr: string;
}

/** Whether `value` is one of the accepted MCP roles. */
export function isMcpRole(value: string): value is McpRole {
  return (MCP_ROLES as readonly string[]).includes(value);
}

/** Build the `mcpServers` JSON-serializable object for `uterm-mcp`. */
export function buildMcpConfig(
  options: { url?: string | undefined; role?: string | undefined } = {},
): McpConfigPayload {
  const url = options.url ?? DEFAULT_MCP_URL;
  const role = options.role ?? DEFAULT_MCP_ROLE;
  if (!isMcpRole(role)) {
    throw new Error(`invalid --role: ${role} (expected one of: ${MCP_ROLES.join(", ")})`);
  }
  return {
    mcpServers: {
      uterm: {
        command: "uterm-mcp",
        args: ["--url", url.replace(/\/+$/, ""), "--role", role],
      },
    },
  };
}

/** Parse CLI arguments for `uterm mcp-config [--url ...] [--role viewer]`. */
export function parseMcpConfigArgs(argv: readonly string[]): McpConfigArgs {
  let url = DEFAULT_MCP_URL;
  let role: string = DEFAULT_MCP_ROLE;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i] as string;
    if (arg === "--url") {
      const next = argv[i + 1];
      if (next === undefined) {
        throw new Error("missing value for --url");
      }
      url = next;
      i += 1;
    } else if (arg.startsWith("--url=")) {
      url = arg.slice("--url=".length);
    } else if (arg === "--role") {
      const next = argv[i + 1];
      if (next === undefined) {
        throw new Error("missing value for --role");
      }
      role = next;
      i += 1;
    } else if (arg.startsWith("--role=")) {
      role = arg.slice("--role=".length);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }

  if (!isMcpRole(role)) {
    throw new Error(`invalid --role: ${role} (expected one of: ${MCP_ROLES.join(", ")})`);
  }
  return { url, role };
}

/** Execute `uterm mcp-config` and return formatted JSON output. */
export function runMcpConfig(argv: readonly string[] = []): McpConfigCommandResult {
  try {
    const parsed = parseMcpConfigArgs(argv);
    const payload = buildMcpConfig(parsed);
    return {
      exitCode: 0,
      stdout: `${JSON.stringify(payload, null, 2)}\n`,
      stderr: "",
    };
  } catch (error) {
    return {
      exitCode: 2,
      stdout: "",
      stderr: `error: ${(error as Error).message}\n`,
    };
  }
}
