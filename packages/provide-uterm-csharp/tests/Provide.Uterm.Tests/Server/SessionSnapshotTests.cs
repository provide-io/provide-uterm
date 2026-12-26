//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>The screen of a session tells an idle terminal from a worker that is gone.</summary>
public sealed class SessionSnapshotTests
{
    private const string Path = "/api/sessions/" + C100Server.Session + "/snapshot";

    private static async Task<JsonElement> ShownAsync(HttpClient http, string query = "")
    {
        var (status, shown) = await SendAsync(http, "GET", Path + query, null);
        Assert.Equal(200, status);
        return shown;
    }

    private static (long? Age, string? Source, bool Requested) Freshness(JsonElement shown) => (
        shown.GetProperty("snapshot_age_ms") is { ValueKind: JsonValueKind.Number } age ? age.GetInt64() : null,
        Text(shown, "snapshot_source"),
        shown.GetProperty("snapshot_requested").GetBoolean());

    [Fact]
    public async Task A_screen_says_how_old_it_is_and_whether_it_was_asked_for()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
        using var http = server.Http(server.AdminToken);
        Assert.Equal(JsonValueKind.Null, (await ShownAsync(http)).ValueKind);

        var state = new WorkerTermState();
        server.Hub.Registry.Put(C100Server.Session, state);
        state.LastSnapshot = new() { ["type"] = "snapshot", ["screen"] = "a", ["ts"] = 0.0, ["event_seq"] = 0 };
        Assert.Equal((null, "cache", false), Freshness(await ShownAsync(http)));

        state.LastSnapshot["ts"] = new RealClock().Wall() - 60;
        var old = Freshness(await ShownAsync(http, "?wait_ms=50"));
        Assert.InRange(old.Age!.Value, 60_000, 90_000);
        Assert.Equal(("cache", true), (old.Source, old.Requested));

        var asked = ShownAsync(http, "?wait_ms=10000");
        await Task.Delay(100);
        state.LastSnapshot = new() { ["type"] = "snapshot", ["screen"] = "b", ["ts"] = new RealClock().Wall() + 60, ["event_seq"] = 1 };
        Assert.Equal((0, "fresh", true), Freshness(await asked));
    }

    [Theory]
    [InlineData("-1")]
    [InlineData("10001")]
    [InlineData("soon")]
    public async Task A_wait_beyond_its_limits_is_refused(string wait)
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        using var answer = await http.GetAsync(Path + "?wait_ms=" + wait);
        Assert.Equal(HttpStatusCode.UnprocessableEntity, answer.StatusCode);
    }
}
