//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;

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

        using var request = new HttpRequestMessage(HttpMethod.Delete, all ? "/api/sessions" : "/api/sessions/" + id) { Content = all ? C100Server.Json(new { filter = new { } }) : null };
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
        await server.Hub.BrowsersStartedAsync();
        Assert.Equal(HttpStatusCode.OK, (await admin.DeleteAsync("/api/sessions/" + id)).StatusCode);

        string? message;
        do
        {
            message = await C100Server.NextMessageAsync(browser);
        }
        while (message is not null && !message.Contains("worker_disconnected", StringComparison.Ordinal));

        Assert.NotNull(message);
    }

    /// <summary>
    /// A session made for whoever asked goes once nobody watches it, a while after so that
    /// a page may be reloaded. One that is created to stay does.
    /// </summary>
    [Fact]
    public async Task An_ephemeral_session_goes_with_its_last_browser()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Server.MaxSessions = 4 });
        server.Server.EphemeralGrace = TimeSpan.FromMilliseconds(300);
        using var admin = server.Http(server.AdminToken);
        var made = await C100Server.ReadJsonAsync(await admin.PostAsync("/api/connect", C100Server.Json(new { connector_type = "shell" })));
        var id = made.GetProperty("session_id").GetString()!;

        await VisitAsync(server, id);
        using (var reloaded = await server.BrowserAsync(server.AdminToken, id))
        {
            await C100Server.NextMessageAsync(reloaded);
            await Task.Delay(600);
            Assert.True(server.Deps.Registry.TryGetDefinition(id, out _));
        }

        await VisitAsync(server, C100Server.Session);
        var deadline = DateTime.UtcNow.AddSeconds(10);
        while ((server.Deps.Registry.TryGetDefinition(id, out _) || server.Hub.Registry.Get(id) is not null) && DateTime.UtcNow < deadline) await Task.Delay(20);
        Assert.False(server.Deps.Registry.TryGetDefinition(id, out _));
        Assert.Null(server.Hub.Registry.Get(id));
        await Task.Delay(600);
        Assert.True(server.Deps.Registry.TryGetDefinition(C100Server.Session, out _));
    }

    /// <summary>What was made again under the name meanwhile is another session.</summary>
    [Fact]
    public async Task What_took_its_name_meanwhile_stays()
    {
        await using var server = await C100Server.StartAsync();
        server.Server.EphemeralGrace = TimeSpan.FromMilliseconds(500);
        using var admin = server.Http(server.AdminToken);
        var body = new { session_id = "again", ephemeral = true };
        (await admin.PostAsync("/api/sessions", C100Server.Json(body))).EnsureSuccessStatusCode();
        await VisitAsync(server, "again");
        (await admin.DeleteAsync("/api/sessions/again")).EnsureSuccessStatusCode();
        (await admin.PostAsync("/api/sessions", C100Server.Json(body))).EnsureSuccessStatusCode();
        await Task.Delay(1000);
        Assert.True(server.Deps.Registry.TryGetDefinition("again", out _));
    }

    /// <summary>A server that stops in the meantime does not wait to remove it.</summary>
    [Fact]
    public async Task A_server_that_stops_removes_nothing()
    {
        var server = await C100Server.StartAsync();
        server.Server.EphemeralGrace = TimeSpan.FromSeconds(1);
        using (var admin = server.Http(server.AdminToken))
        {
            (await admin.PostAsync("/api/sessions", C100Server.Json(new { session_id = "left", ephemeral = true }))).EnsureSuccessStatusCode();
        }

        await VisitAsync(server, "left");
        await Task.Delay(300);
        Assert.Empty(server.Hub.Conn.BrowsersOf("left"));
        await server.DisposeAsync();
        await Task.Delay(server.Server.EphemeralGrace + TimeSpan.FromMilliseconds(300));
        Assert.True(server.Deps.Registry.TryGetDefinition("left", out _));
    }

    /// <summary>Whatever makes a session is held to the server's limit.</summary>
    [Theory]
    [InlineData("/api/sessions")]
    [InlineData("/api/connect")]
    [InlineData("/api/tunnels")]
    public async Task No_more_are_made_than_the_server_takes(string path)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Server.MaxSessions = 1 });
        using var admin = server.Http(server.AdminToken);
        var refused = await admin.PostAsync(path, C100Server.Json(new { session_id = "more", connector_type = "shell", tunnel_type = "terminal" }));
        Assert.Equal((HttpStatusCode.Conflict, """{"detail":"session limit reached: max_sessions=1"}"""), (refused.StatusCode, await refused.Content.ReadAsStringAsync()));
    }

    private static async Task VisitAsync(C100Server server, string id)
    {
        using var browser = await server.BrowserAsync(server.AdminToken, id);
        await C100Server.NextMessageAsync(browser);
        await browser.CloseAsync(System.Net.WebSockets.WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
    }
}
