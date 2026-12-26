//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>Which sessions a bulk delete takes, and which filters it refuses, testdata/bulkdelete_golden.json.</summary>
public sealed class BulkDeleteTests
{
    private const string Corpus = "bulkdelete_golden.json";

    [Fact]
    public async Task Only_a_filter_that_is_all_understood_deletes_anything()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions.Clear() });
        var registry = server.Deps.Registry;
        var sessions = Rows(Corpus, "sessions", 5).ToList();
        using var http = server.Http(server.AdminToken);
        foreach (var row in Rows(Corpus, "cases", 44))
        {
            foreach (var session in sessions)
            {
                var id = Text(session, "session_id")!;
                registry.Upsert(new SessionDefinition { SessionId = id, ConnectorType = "shell" });
                Assert.True(registry.TryGetStatus(id, out var status));
                var ago = session.GetProperty("stopped_ago_s");
                status.LifecycleState = Text(session, "state")!;
                status.StoppedAt = ago.ValueKind == JsonValueKind.Null
                    ? null : DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0 - ago.GetDouble();
            }

            var (answered, said) = await SendAsync(http, "DELETE", "/api/sessions", Text(row, "body"));

            var left = sessions.Select(session => Text(session, "session_id")!).Where(id => registry.TryGetDefinition(id, out _));
            Assert.Equal(
                (row.GetRawText(), row.GetProperty("status").GetInt32(), string.Join(',', row.GetProperty("left").EnumerateArray())),
                (row.GetRawText(), answered, string.Join(',', left)));
            if (answered == 200) Assert.Equal(row.GetProperty("deleted").GetInt32(), said.GetProperty("deleted").GetInt32());
            else if (Text(row, "detail") is { } detail) Assert.Equal((row.GetRawText(), detail), (row.GetRawText(), Text(said, "detail")));
        }
    }
}
