//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A body that cannot be read is no empty one: every route that takes a body answers what
/// is none as the reference does, instead of going by its defaults.
/// </summary>
public sealed class RequestBodyTests
{
    private const string Corpus = "requestbodies_golden.json";

    public static TheoryData<string, string> Routes()
    {
        var routes = new TheoryData<string, string>();
        foreach (var route in Rows(Corpus, "routes", 23)) routes.Add(Text(route, "method")!, Text(route, "path")!);
        return routes;
    }

    private static async Task<HttpResponseMessage> AskAsync(JsonElement route, JsonElement sent)
    {
        var server = await C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Sessions = [new SessionDefinition { SessionId = "s1", ConnectorType = "shell", AutoStart = false, TenantId = "acme" }];
            },
            Deps = (config, hub) =>
            {
                config.Auth.Mode = "header";
                config.Auth.HeaderModeAcknowledged = true;
                config.Auth.ApiKeysEnabled = true;
                return C100Server.Default(config, hub, tunnels: new MemoryTunnelStore());
            },
        });
        await using var _ = server;
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseUrl) };
        foreach (var (name, value) in new[] { ("x-uterm-principal", "alice"), ("x-uterm-role", "admin"), ("x-uterm-tenant", "acme") })
        {
            http.DefaultRequestHeaders.Add(name, value);
        }

        Assert.True(server.Hub.Conn.RegisterWorker("s1", new RecordingWorker()));
        async Task<string> MadeAsync(string at, string key)
        {
            var good = at.EndsWith("acquire", StringComparison.Ordinal) ? "{}"
                : Rows(Corpus, "routes", 23).Single(one => Text(one, "path") == at).GetProperty("good").GetRawText();
            var (status, made) = await SendAsync(http, "POST", at, good);
            Assert.True(status is 200 or 201, made.GetRawText());
            return made.GetProperty(key).GetString()!;
        }

        var path = Text(route, "path")!;
        foreach (var (what, at, key) in new[]
        {
            ("{profile}", "/api/profiles", "profile_id"), ("{group}", "/api/fanout/groups", "group_id"),
            ("{target}", "/api/graphical-targets", "target_id"), ("{lease}", "/worker/s1/hijack/acquire", "hijack_id"),
        })
        {
            if (path.Contains(what, StringComparison.Ordinal)) path = path.Replace(what, await MadeAsync(at, key), StringComparison.Ordinal);
        }

        using var request = new HttpRequestMessage(new HttpMethod(Text(route, "method")!), path);
        var body = Text(sent, "body");
        request.Content = new ByteArrayContent(
            body is null ? [] : body == "@good" ? Encoding.UTF8.GetBytes(route.GetProperty("good").GetRawText()) : Convert.FromHexString(body));
        if (Text(sent, "type") is { } type) request.Content.Headers.ContentType = MediaTypeHeaderValue.Parse(type);
        return await http.SendAsync(request);
    }

    [Theory]
    [MemberData(nameof(Routes))]
    public async Task What_is_no_object_is_answered_as_the_reference_does(string method, string path)
    {
        var route = Rows(Corpus, "routes", 23).Single(one => Text(one, "path") == path && Text(one, "method") == method);
        var bodies = Rows(Corpus, "bodies", 19);
        var wrong = new List<string>();
        for (var i = 0; i < bodies.Count; i++)
        {
            using var answer = await AskAsync(route, bodies[i]);
            var expected = route.GetProperty("statuses")[i].GetInt32();
            var said = await answer.Content.ReadAsStringAsync();
            var detail = route.GetProperty("details")[i].GetString();
            var told = detail is null ? null : JsonDocument.Parse(said).RootElement.TryGetProperty("detail", out var own) ? own.GetString() : null;
            if ((int)answer.StatusCode != expected || told != detail)
            {
                wrong.Add($"{Text(bodies[i], "name")}: {(int)answer.StatusCode} {told}, not {expected} {detail}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }
}
