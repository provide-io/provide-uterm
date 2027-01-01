//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;

namespace Provide.Uterm.Cli;

/// <summary>
/// <c>uterm mcp-config</c> — print a copy-pasteable <c>mcpServers</c> JSON snippet.
/// Parity with Python <c>provide.uterm.cli.mcp_config</c>.
/// </summary>
public static class McpConfigCommand
{
    public const string DefaultMcpUrl = "http://127.0.0.1:8780";
    public const string DefaultMcpRole = "viewer";

    public static readonly IReadOnlyList<string> McpRoles = new[] { "viewer", "operator", "admin" };

    private static readonly JsonSerializerOptions IndentedJson = new()
    {
        WriteIndented = true,
    };

    public static Dictionary<string, object> BuildMcpConfig(
        string url = DefaultMcpUrl,
        string role = DefaultMcpRole)
    {
        if (!McpRoles.Contains(role, StringComparer.Ordinal))
        {
            throw new ArgumentException(
                $"invalid --role '{role}'; expected one of: {string.Join(", ", McpRoles)}",
                nameof(role));
        }

        return new Dictionary<string, object>
        {
            ["mcpServers"] = new Dictionary<string, object>
            {
                ["uterm"] = new Dictionary<string, object>
                {
                    ["command"] = "uterm-mcp",
                    ["args"] = new[] { "--url", url.TrimEnd('/'), "--role", role },
                },
            },
        };
    }

    internal static readonly Command Spec = new(
        "mcp-config", "Print MCP client configuration", "Print mcpServers JSON for an MCP client.",
        [new("--url", "server URL", "URL", Default: DefaultMcpUrl),
         new("--role", "client role", "ROLE", Default: DefaultMcpRole, Choices: [.. McpRoles])],
        ExecuteAsync);

    private static Task<int> ExecuteAsync(Given given, TextWriter o, TextWriter e)
    {
        var payload = BuildMcpConfig(given.Needed("--url"), given.Needed("--role"));
        o.WriteLine(JsonSerializer.Serialize(payload, IndentedJson));
        return Task.FromResult(0);
    }
}
