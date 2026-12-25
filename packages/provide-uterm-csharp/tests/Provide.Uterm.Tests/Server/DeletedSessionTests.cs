//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>A deleted session stops: its connector, its worker and those who watch it.</summary>
public sealed class DeletedSessionTests
{
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_deleted_session_leaves_no_worker_behind(bool all)
    {
        await using var server = await C100Server.StartAsync();
        using var admin = server.Http(server.AdminToken);
        var made = await C100Server.ReadJsonAsync(await admin.PostAsync("/api/connect", C100Server.Json(new { connector_type = "shell" })));
        var id = made.GetProperty("session_id").GetString()!;
        Assert.NotNull(server.Hub.Registry.Get(id)?.WorkerWs);

        using var request = new HttpRequestMessage(HttpMethod.Delete, all ? "/api/sessions" : "/api/sessions/" + id) { Content = all ? C100Server.Json(new { }) : null };
        Assert.Equal(HttpStatusCode.OK, (await admin.SendAsync(request)).StatusCode);
        Assert.Null(server.Hub.Registry.Get(id)?.WorkerWs);

        // Nor does a later one of the same name find the old one's screen.
        Assert.Equal(HttpStatusCode.OK, (await admin.PostAsync("/api/sessions", C100Server.Json(new { session_id = id }))).StatusCode);
        var state = await C100Server.ReadJsonAsync(await admin.GetAsync("/api/sessions/" + id));
        Assert.False(state.GetProperty("connected").GetBoolean());
        var events = await (await admin.GetAsync($"/api/sessions/{id}/events")).Content.ReadAsStringAsync();
        Assert.DoesNotContain("session_started", events, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Those_who_watch_it_are_told()
    {
        await using var server = await C100Server.StartAsync();
        using var admin = server.Http(server.AdminToken);
        var made = await C100Server.ReadJsonAsync(await admin.PostAsync("/api/connect", C100Server.Json(new { connector_type = "shell" })));
        var id = made.GetProperty("session_id").GetString()!;
        using var browser = await server.BrowserAsync(server.AdminToken, id);
        Assert.NotNull(await C100Server.NextMessageAsync(browser));
        while (server.Hub.StartupPendingBrowsers.Count > 0) await Task.Delay(5);
        Assert.Equal(HttpStatusCode.OK, (await admin.DeleteAsync("/api/sessions/" + id)).StatusCode);

        string? message;
        do
        {
            message = await C100Server.NextMessageAsync(browser);
        }
        while (message is not null && !message.Contains("worker_disconnected", StringComparison.Ordinal));

        Assert.NotNull(message);
    }
}
