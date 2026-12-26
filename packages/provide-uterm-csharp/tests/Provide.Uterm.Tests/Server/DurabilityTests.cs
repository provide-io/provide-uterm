//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;
using Xunit;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>What the server says of itself: what a restart takes, and what it does not.</summary>
public sealed class DurabilityTests
{
    [Fact]
    public async Task Whoever_is_signed_in_learns_what_outlives_a_restart()
    {
        const string Corpus = "durability_golden.json";
        var key = Golden("gatewaypass_golden.json", "keys").GetProperty("office");
        foreach (var row in Rows(Corpus, "servers", 4))
        {
            await using var server = await C100Server.StartAsync(new()
            {
                Configure = config =>
                {
                    config.ControlPlane.Backend = Text(row, "backend")!;
                    config.Server.PublicBaseUrl = "https://uterm.example";
                    if (row.GetProperty("gateway").GetBoolean()) config.Auth.Gateways = [new("office", Text(key, "public_pem")!)];
                },
            });
            using var viewer = server.Http(server.Token("vera", "viewer"));
            var (status, said) = await SendAsync(viewer, "GET", Golden(Corpus, "path").GetString()!);
            Assert.Equal((200, JsonSerializer.Serialize(row.GetProperty("said"))), (status, JsonSerializer.Serialize(said)));
        }
    }
}
