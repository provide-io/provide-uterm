//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// The limits in a request's query, as the reference declares them on its routes: what is
/// out of them is refused, and not brought into them.
/// </summary>
public sealed class QueryLimitTests
{
    private const string Lease = "/worker/demo/hijack/{lease}/events";
    private const string Events = "/api/sessions/demo/events";

    private static string Times(string text, int count) => string.Concat(Enumerable.Repeat(Uri.EscapeDataString(text), count));

    public static TheoryData<string, string, string[], string[]> Limits() => new()
    {
        { Lease, "after_seq", ["0", "7", "2147483647"], ["-1", "", "x", "1.5"] },
        { Lease, "limit", ["1", "2000", " 5.0", "+2", "1_0"], ["0", "2001", "", "x", "1.5"] },
        { Events, "limit", ["1", "500"], ["0", "501", "", "all"] },
        { Events + "/watch?max_events=1", "timeout_ms", ["100"], ["99", "30001", "soon"] },
        { Events + "/watch?timeout_ms=100", "max_events", ["1", "200"], ["0", "201", ""] },
        { Events + "/watch?timeout_ms=100", "pattern", ["", Times("x", 200), Times("\U0001F511", 200)], [Times("x", 201), Times("\U0001F511", 201), "("] },
        { Events + "/watch?timeout_ms=100", "event_types", ["", "term,%20snapshot", Times("x", 500)], [Times("x", 501)] },
        { Events + "/stream", "pattern", ["", Times("x", 200)], [Times("x", 201), "("] },
        { Events + "/stream", "event_types", ["", Times("x", 500)], [Times("x", 501)] },
        { "/api/sessions", "q", ["", Times("x", 200), Times("\U0001F511", 200)], [Times("x", 201)] },
        { "/api/sessions", "limit", ["1", "200"], ["0", "201", "ten"] },
        { "/api/sessions", "offset", ["0", "99"], ["-1", "x"] },
    };

    [Theory]
    [MemberData(nameof(Limits))]
    public async Task What_is_out_of_a_limit_is_refused(string path, string key, string[] good, string[] bad)
    {
        await using var s = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
        using var http = s.Http(s.AdminToken);
        s.Hub.Conn.RegisterWorker("demo", new Hub.RecordingWorker());
        var (_, lease) = await SendAsync(http, "POST", "/worker/demo/hijack/acquire", "{}");
        path = path.Replace("{lease}", Text(lease, "hijack_id")) + (path.Contains('?') ? "&" : "?") + key + "=";
        foreach (var value in good) Assert.Equal((value, 200), (value, (await SendAsync(http, "GET", path + value)).Status));
        foreach (var value in bad) Assert.Equal((value, 422), (value, (await SendAsync(http, "GET", path + value)).Status));
    }

    [Fact]
    public async Task The_list_of_sessions_is_filtered_sorted_and_paged()
    {
        await using var s = await C100Server.StartAsync(new()
        {
            Configure = config => config.Sessions =
            [
                new SessionDefinition { SessionId = "a", DisplayName = "Zebra", ConnectorType = "shell", AutoStart = false, Visibility = "public", Tags = ["x", "Blue"] },
                new SessionDefinition { SessionId = "b", DisplayName = "Yak", ConnectorType = "telnet", AutoStart = false, Visibility = "private", Tags = ["y"] },
                new SessionDefinition { SessionId = "c", DisplayName = "Ant", ConnectorType = "shell", AutoStart = false, Visibility = "private" },
            ],
        });
        using var http = s.Http(s.AdminToken);
        foreach (var (query, expected) in new[]
        {
            ("sort=session_id", "cba"), ("sort=session_id&order=asc", "abc"), ("sort=display_name&order=asc", "cba"),
            ("sort=session_id&order=asc&limit=1", "a"), ("sort=session_id&order=asc&limit=1&offset=1", "b"), ("offset=9", ""),
            ("tag=x", "a"), ("tag=x&tag=y&sort=session_id", "ba"), ("tag=z", ""),
            ("connector_type=telnet", "b"), ("visibility=public", "a"), ("state=stopped&sort=session_id&order=asc", "abc"), ("state=running", ""),
            ("q=BLUE", "a"), ("q=yak", "b"), ("q=C&sort=session_id", "c"), ("q=nothing", ""),
        })
        {
            var (_, listed) = await SendAsync(http, "GET", "/api/sessions?" + query);
            Assert.Equal((query, expected), (query, string.Concat(listed.EnumerateArray().Select(one => Text(one, "session_id")))));
        }

        // Neither a word nor a direction that is not known is an error: by age it is, the newest first.
        Assert.Equal(3, (await SendAsync(http, "GET", "/api/sessions?sort=size&order=up")).Body.GetArrayLength());
    }
}
