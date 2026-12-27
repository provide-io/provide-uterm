//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Tomlyn.Model;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public sealed class SessionIdUnicodeTests
{
    [Fact]
    public void Session_ids_obey_the_shared_route_and_creation_alphabets()
    {
        const string prefix = "/api/sessions/";
        foreach (var row in Golden("apiroutes_golden.json", "matches").EnumerateArray())
        {
            var path = Text(row, "path")!;
            if (!path.StartsWith(prefix, StringComparison.Ordinal) || Text(row, "method") != "GET" || path[prefix.Length..].Contains('/')) continue;
            Assert.Equal(Text(row, "operation") == "sessions.get", UtermServer.SessionPathId(path[prefix.Length..]));
        }

        foreach (var row in Golden("sessiondef_golden.json", "cases").EnumerateArray())
        {
            if (!Text(row, "name")!.Contains("identifier", StringComparison.Ordinal)
                || !row.GetProperty("kwargs").TryGetProperty("session_id", out var raw) || raw.ValueKind != JsonValueKind.String) continue;
            var entry = new TomlTable { ["session_id"] = raw.GetString()! };
            if (row.TryGetProperty("accepted", out var accepted))
                Assert.Equal(Text(accepted, "session_id"), SessionLoader.FromTable(entry).SessionId);
            else Assert.Equal(Text(row.GetProperty("errors")[0], "msg"),
                "Value error, " + Assert.Throws<ArgumentException>(() => SessionLoader.FromTable(entry)).Message);
        }
    }

    [Fact]
    public async Task Created_sessions_can_be_read_changed_and_removed_by_their_unicode_id()
    {
        await using var world = await C100Server.StartAsync();
        using var http = world.Http(world.AdminToken);
        foreach (var id in new[] { "späher", "日本", "shell٣", "ｗ1", "AⅧ𐐀", "端末" })
        {
            var create = JsonSerializer.Serialize(new { session_id = id, auto_start = false });
            Assert.Equal(200, (await SendAsync(http, "POST", "/api/sessions", create)).Status);
            var path = "/api/sessions/" + Uri.EscapeDataString(id);
            Assert.Equal(id, Text((await SendAsync(http, "GET", path)).Body, "session_id"));
            Assert.Equal(200, (await SendAsync(http, "PATCH", path, """{"display_name":"updated"}""")).Status);
            using var deleted = await http.DeleteAsync(path);
            Assert.True(deleted.IsSuccessStatusCode);
        }
        foreach (var id in new[] { "shell²", "café", "a.b", new string('端', 67) })
            Assert.Equal(422, (await SendAsync(http, "POST", "/api/sessions", JsonSerializer.Serialize(new { session_id = id }))).Status);
    }
}
