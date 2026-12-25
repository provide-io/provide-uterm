//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Manager;

namespace Provide.Uterm.Tests;

/// <summary>
/// The names an agent may have, against security_platform_golden.json. This
/// manager keeps its agents in memory and starts no process, so the corpus's
/// agent_stop, uid_map, pty_spawn and passwd sections have nothing to replay against.
/// </summary>
public sealed class ManagerAgentIdGoldenTests
{
    [Fact]
    public void An_agent_is_spawned_only_under_a_name_the_reference_accepts()
    {
        var rows = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_platform_golden.json")))
            .RootElement.GetProperty("agent_ids").EnumerateArray().ToList();
        Assert.Equal(19, rows.Count);
        foreach (var row in rows)
        {
            var id = row.GetProperty("id").GetString()!;
            var manager = new AgentManager();
            var refused = Record.Exception(() => manager.Spawn(agentId: id));
            Assert.Equal((id, row.GetProperty("accepted").GetBoolean()), (id, refused is null));
            Assert.Equal(refused is null ? [id] : [], manager.List().Select(a => a.AgentId));
        }

        Assert.StartsWith(
            "Invalid agent id: '../escape'",
            Assert.Throws<ArgumentException>(() => new AgentManager().Spawn(agentId: "../escape")).Message,
            StringComparison.Ordinal);
        Assert.StartsWith("agent-", new AgentManager().Spawn().AgentId, StringComparison.Ordinal);
    }
}
