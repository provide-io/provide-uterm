//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.IdentityModel.Tokens.Jwt;
using System.Net;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// JSON that comes from outside may nest 64 levels, a control frame 32. What nests
/// deeper is answered as JSON that cannot be read, wherever it arrives.
/// </summary>
public sealed class JsonNestingTests
{
    private static readonly int[] TooDeep = [65, 5000, 200000];

    private static readonly (string Method, string Path)[] Routes =
    [
        ("POST", "/api/sessions"),
        ("PATCH", "/api/sessions/demo"),
        ("POST", "/api/sessions/demo/annotate"),
        ("POST", "/api/sessions/demo/mode"),
        ("POST", "/api/sessions/demo/clear"),
        ("POST", "/api/sessions/demo/analyze"),
        ("POST", "/api/sessions/demo/webhooks"),
        ("POST", "/api/sessions/demo/viewers/revoke"),
        ("POST", "/worker/demo/hijack/acquire"),
        ("POST", "/worker/demo/hijack/{lease}/heartbeat"),
        ("POST", "/worker/demo/hijack/{lease}/send"),
        ("POST", "/worker/demo/hijack/{lease}/step"),
        ("POST", "/worker/demo/hijack/{lease}/gui/click"),
        ("POST", "/worker/demo/hijack/{lease}/gui/type"),
        ("POST", "/worker/demo/hijack/{lease}/gui/key"),
        ("POST", "/worker/demo/hijack/{lease}/gui/drag"),
        ("POST", "/worker/demo/input_mode"),
        ("POST", "/worker/demo/gui/attach"),
        ("POST", "/api/graphical-targets"),
        ("PUT", "/api/graphical-targets/{missing}"),
        ("POST", "/api/tunnels"),
        ("POST", "/api/fanout/groups"),
        ("POST", "/api/fanout/groups/{missing}/send"),
        ("POST", "/api/fanout/groups/{missing}/grants"),
        ("POST", "/api/profiles"),
        ("PUT", "/api/profiles/{missing}"),
        ("POST", "/api/profiles/{missing}/connect"),
        ("POST", "/api/keys"),
        ("POST", "/api/approvals/{missing}/approve"),
        ("POST", "/api/approvals/{missing}/reject"),
        ("DELETE", "/api/sessions"),
        ("POST", "/api/connect"),
    ];

    /// <summary>An object of so many levels, itself the first.</summary>
    internal static string Object(int levels, string key = "x", string fields = "") =>
        $$"""{{{fields}}"{{key}}":{{Arrays(levels - 1)}}}""";

    internal static string Arrays(int levels) => new string('[', levels) + new string(']', levels);

    [Fact]
    public async Task A_request_body_is_answered_as_one_that_cannot_be_read()
    {
        var expected = await AnswersAsync("{");
        Assert.DoesNotContain(expected, answer => answer.EndsWith(" 500", StringComparison.Ordinal));
        foreach (var levels in TooDeep)
        {
            Assert.Equal(expected, await AnswersAsync(Object(levels)));
            Assert.Equal(expected, await AnswersAsync(Arrays(levels)));
        }

        Assert.Equal(expected, await AnswersAsync("{\"x\":" + new string('[', 5000)));
    }

    private static async Task<List<string>> AnswersAsync(string body)
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var answers = new List<string>();
        foreach (var (method, path) in Routes)
        {
            using var request = new HttpRequestMessage(
                new HttpMethod(method), path.Replace("{lease}", new string('a', 32), StringComparison.Ordinal).Replace("{missing}", "none", StringComparison.Ordinal))
            {
                Content = new StringContent(body, Encoding.UTF8, "application/json"),
            };
            using var response = await http.SendAsync(request);
            answers.Add($"{method} {path} {(int)response.StatusCode}");
        }

        return answers;
    }

    /// <summary>What nests as deep as it may is no reason for an error of the server's own.</summary>
    [Theory]
    [InlineData("/api/sessions", "connector_config", """ "session_id":"s","connector_type":"shell", """)]
    [InlineData("/api/profiles", "connector_config", """ "name":"p","connector_type":"shell", """)]
    public async Task A_body_as_deep_as_allowed_is_read(string path, string key, string fields)
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.TokenFor("admin", "acme", "admin"));
        foreach (var levels in new[] { 62, 63, 64 })
        {
            var body = $$"""{{{fields.Replace("\"s\"", $"\"s{levels}\"", StringComparison.Ordinal)}}"{{key}}":{{Object(levels - 1)}}}""";
            using var made = await http.PostAsync(new Uri(path, UriKind.Relative), new StringContent(body, Encoding.UTF8, "application/json"));
            Assert.True(made.IsSuccessStatusCode, $"{path} at {levels}: {(int)made.StatusCode}");
            using var read = await http.GetAsync(new Uri(path, UriKind.Relative));
            Assert.Equal(HttpStatusCode.OK, read.StatusCode);
        }
    }

    [Theory]
    [InlineData(32, true)]
    [InlineData(64, true)]
    [InlineData(65, false)]
    [InlineData(5000, false)]
    public async Task A_token_signs_in_with_claims_as_deep_as_allowed(int levels, bool accepted)
    {
        await using var server = await C100Server.StartAsync();
        var parts = server.AdminToken.Split('.');
        var claims = Encoding.UTF8.GetString(Base64UrlEncoder.DecodeBytes(parts[1]));
        var header = Encoding.UTF8.GetString(Base64UrlEncoder.DecodeBytes(parts[0]));
        var deeper = "," + Object(levels)[1..];
        foreach (var token in new[]
                 {
                     Signed(server, header, claims[..^1] + deeper),
                     Signed(server, header[..^1] + deeper, claims),
                 })
        {
            using var http = server.Http(token);
            using var response = await http.GetAsync(new Uri("/api/sessions", UriKind.Relative));
            Assert.Equal(accepted ? HttpStatusCode.OK : HttpStatusCode.Unauthorized, response.StatusCode);
        }
    }

    private static string Signed(C100Server server, string header, string claims)
    {
        var text = Base64UrlEncoder.Encode(header) + "." + Base64UrlEncoder.Encode(claims);
        var mark = HMACSHA256.HashData(Encoding.UTF8.GetBytes(server.Config.Auth.JwtPublicKeyPem!), Encoding.ASCII.GetBytes(text));
        return text + "." + Base64UrlEncoder.Encode(mark);
    }

    [Fact]
    public async Task A_token_nobody_signed_is_refused_at_every_length()
    {
        await using var server = await C100Server.StartAsync();
        var auth = Assert.IsType<Uterm.ServerAuth.LocalIdentityProvider>(server.Deps.Auth);
        var header = """{"alg":"HS256","typ":"JWT"}""";
        foreach (var levels in TooDeep)
        {
            foreach (var (head, claims) in new[] { (header, Object(levels)), (Object(levels, fields: header[1..^1] + ","), "{}"), (Arrays(levels), Arrays(levels)) })
            {
                var token = Base64UrlEncoder.Encode(head) + "." + Base64UrlEncoder.Encode(claims) + ".c2ln";
                await Assert.ThrowsAnyAsync<Exception>(() => auth.PrincipalFromJwtTokenAsync(token));
            }
        }
    }

    [Theory]
    [InlineData(32, null)]
    [InlineData(33, "control payload nests deeper than 32")]
    [InlineData(64, "control payload nests deeper than 32")]
    [InlineData(65, "control payload nests deeper than 32")]
    [InlineData(5000, "control payload nests deeper than 32")]
    [InlineData(200000, "control payload nests deeper than 32")]
    public void A_control_frame_nests_32_levels(int levels, string? refusal)
    {
        foreach (var payload in new[] { Object(levels, fields: """ "type":"x","s":"[[{{\"[", """), """{"type":"x","y":""" + string.Concat(Enumerable.Repeat("{\"\":", levels - 1)) + "1" + new string('}', levels) })
        {
            var frame = $"\u0010\u0002{Encoding.UTF8.GetByteCount(payload):x8}:{payload}";
            if (refusal is null)
            {
                Assert.Single(new ControlFrameDecoder().Feed(frame));
            }
            else
            {
                Assert.Equal(refusal, Assert.Throws<ProtocolException>(() => new ControlFrameDecoder().Feed(frame)).Message);
            }
        }
    }

    [Fact]
    public async Task A_tunnel_frame_that_cannot_be_read_leaves_the_tunnel_open()
    {
        await using var server = await C100Server.StartAsync();
        var worker = new Silent();
        Assert.True(server.Hub.Conn.RegisterWorker("tw", worker));
        var before = server.Hub.Registry.Get("tw")!.Events.Count;
        foreach (var levels in TooDeep)
        {
            foreach (var channel in new[] { TunnelProtocol.ChannelControl, TunnelProtocol.ChannelHttp })
            {
                var payload = Encoding.UTF8.GetBytes(Object(levels, fields: """ "type":"http_req", """));
                Assert.True(await server.Server.ProcessTunnelFrameAsync("tw", worker, new TunnelFrame { Channel = channel, Payload = payload }, new TunnelText()));
                Assert.ThrowsAny<JsonException>(() => TunnelCodec.DecodeControl(payload));
            }
        }

        Assert.Equal(before, server.Hub.Registry.Get("tw")!.Events.Count);
    }

    [Fact]
    public async Task A_browser_that_sends_such_a_frame_is_closed_and_the_server_goes_on()
    {
        await using var server = await C100Server.StartAsync();
        foreach (var levels in new[] { 33, 5000, 200000 })
        {
            using var browser = await server.BrowserAsync(server.AdminToken);
            var payload = Object(levels, fields: """ "type":"input", """);
            var frame = $"\u0010\u0002{Encoding.UTF8.GetByteCount(payload):x8}:{payload}";
            await browser.SendAsync(Encoding.UTF8.GetBytes(frame), WebSocketMessageType.Text, true, default);
            while (await C100Server.NextMessageAsync(browser) is not null)
            {
            }

            Assert.NotEqual(WebSocketState.Open, browser.State);
        }

        using var http = server.Http(server.AdminToken);
        using var response = await http.GetAsync(new Uri("/api/sessions", UriKind.Relative));
        Assert.Equal(HttpStatusCode.OK, response.StatusCode);
    }

    [Fact]
    public async Task An_mcp_message_that_cannot_be_read_ends_its_own_connection()
    {
        await using var server = await C100Server.StartAsync();
        foreach (var levels in TooDeep)
        {
            using var socket = new ClientWebSocket();
            socket.Options.SetRequestHeader("Authorization", "Bearer " + server.AdminToken);
            await socket.ConnectAsync(new Uri(server.BaseUrl.Replace("http", "ws", StringComparison.Ordinal) + "/mcp"), default);
            var message = Object(levels, "params", """ "jsonrpc":"2.0","id":1,"method":"tools/list", """);
            await socket.SendAsync(Encoding.UTF8.GetBytes(message), WebSocketMessageType.Text, true, default);
            using var patience = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            var answer = await Record.ExceptionAsync(async () =>
            {
                while (socket.State == WebSocketState.Open)
                {
                    await socket.ReceiveAsync(new byte[4096], patience.Token);
                }
            });
            Assert.IsNotType<OperationCanceledException>(answer, exactMatch: false);
        }

        using var http = server.Http(server.AdminToken);
        using var response = await http.GetAsync(new Uri("/api/sessions", UriKind.Relative));
        Assert.Equal(HttpStatusCode.OK, response.StatusCode);
    }

    [Fact]
    public async Task A_recording_is_served_without_the_lines_that_cannot_be_read()
    {
        var directory = Directory.CreateTempSubdirectory("nesting-");
        try
        {
            using var store = new LocalFileStore(directory.FullName);
            await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false, Deps = (config, hub) => C100Server.Default(config, hub, recording: store) });
            using var http = server.Http(server.AdminToken);
            foreach (var (levels, count) in new[] { (64, 2), (65, 1), (200000, 1) })
            {
                await File.WriteAllTextAsync(
                    Path.Combine(directory.FullName, "demo.jsonl"), Object(levels, "data", """ "event":"x", """) + "\n{\"event\":\"last\"}\n");
                using var response = await http.GetAsync(new Uri("/api/sessions/demo/recording/entries", UriKind.Relative));
                Assert.Equal(HttpStatusCode.OK, response.StatusCode);
                using var entries = JsonDocument.Parse(await response.Content.ReadAsStringAsync(), new JsonDocumentOptions { MaxDepth = 100 });
                Assert.Equal(count, entries.RootElement.GetArrayLength());
            }
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }
}
