//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import {
  buildMcpConfig,
  DEFAULT_MCP_ROLE,
  DEFAULT_MCP_URL,
  isMcpRole,
  MCP_ROLES,
  parseMcpConfigArgs,
  runMcpConfig,
} from "./mcp-config.ts";

describe("uterm mcp-config", () => {
  it("builds default mcpServers JSON matching Python contract", () => {
    expect(buildMcpConfig()).toEqual({
      mcpServers: {
        uterm: {
          command: "uterm-mcp",
          args: ["--url", DEFAULT_MCP_URL, "--role", DEFAULT_MCP_ROLE],
        },
      },
    });
  });

  it("strips trailing slashes and supports all valid roles", () => {
    for (const role of MCP_ROLES) {
      expect(isMcpRole(role)).toBe(true);
      expect(buildMcpConfig({ url: "http://localhost:9000///", role })).toEqual({
        mcpServers: {
          uterm: {
            command: "uterm-mcp",
            args: ["--url", "http://localhost:9000", "--role", role],
          },
        },
      });
    }
    expect(isMcpRole("superuser")).toBe(false);
    expect(() => buildMcpConfig({ role: "superuser" })).toThrow("invalid --role: superuser");
  });

  it("parses --url and --role flags in both forms", () => {
    expect(parseMcpConfigArgs([])).toEqual({ url: DEFAULT_MCP_URL, role: "viewer" });
    expect(parseMcpConfigArgs(["--url", "http://127.0.0.1:9999", "--role", "operator"])).toEqual({
      url: "http://127.0.0.1:9999",
      role: "operator",
    });
    expect(parseMcpConfigArgs(["--url=https://uterm.example", "--role=admin"])).toEqual({
      url: "https://uterm.example",
      role: "admin",
    });
  });

  it("rejects missing values, unknown flags, and invalid roles", () => {
    expect(() => parseMcpConfigArgs(["--url"])).toThrow("missing value for --url");
    expect(() => parseMcpConfigArgs(["--role"])).toThrow("missing value for --role");
    expect(() => parseMcpConfigArgs(["--role", "root"])).toThrow("invalid --role: root");
    expect(() => parseMcpConfigArgs(["--bogus"])).toThrow("unknown argument: --bogus");
  });

  it("runs CLI command and formats pretty JSON", () => {
    const ok = runMcpConfig(["--url", "http://127.0.0.1:8780/", "--role", "admin"]);
    expect(ok.exitCode).toBe(0);
    expect(ok.stderr).toBe("");
    expect(JSON.parse(ok.stdout)).toEqual({
      mcpServers: {
        uterm: {
          command: "uterm-mcp",
          args: ["--url", "http://127.0.0.1:8780", "--role", "admin"],
        },
      },
    });

    const bad = runMcpConfig(["--role", "nope"]);
    expect(bad.exitCode).toBe(2);
    expect(bad.stdout).toBe("");
    expect(bad.stderr).toContain("invalid --role: nope");
  });
});
