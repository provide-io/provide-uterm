//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.IO.Compression;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.Extensions.Logging;
using Provide.Uterm.TunnelClient;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Cli;

/// <summary><c>uterm inspect</c>: what clients and viewers see of a proxy, and what viewers can do.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliInspectTests
{
    // --- what the reference does ---

    [Fact]
    public async Task It_asks_and_says_what_the_reference_does()
    {
        foreach (var row in Rows("inspect_golden.json", "cases", 14))
        {
            await using var desk = await TunnelDesk.OpenAsync();
            string Here(string text) => text.Replace("https://warp.example/app", "https://uterm.example/app", StringComparison.Ordinal);
            desk.Tunnel.Clear();
            var isElsewhere = false;
            foreach (var one in row.GetProperty("tunnel_info").EnumerateObject())
            {
                var value = Here(one.Value.GetString()!);
                isElsewhere |= value.StartsWith("wss:", StringComparison.Ordinal);
                desk.Tunnel[one.Name] = isElsewhere && one.Name == "ws_endpoint" ? desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/t" : value;
            }

            var given = row.GetProperty("args");
            var args = new List<string> { "inspect", $"{given.GetProperty("port").GetInt32()}", "--server", desk.Url + (given.GetProperty("server").GetString()!.EndsWith('/') ? "/" : "") };
            foreach (var one in given.EnumerateObject().Where(one => one.Name is not ("server" or "port")))
            {
                args.Add("--" + one.Name.Replace('_', '-'));
                // The port of the row may be somebody's on this machine.
                if (one.Value.ValueKind is not JsonValueKind.True) args.Add(one.Name == "listen_port" ? $"{FreePort()}" : one.Value.ToString());
            }

            await using var command = new RunningCommand([.. args]);
            await command.SaysAsync("proxy listening on ");
            command.Stop();
            var (status, said, errors) = await command.EndAsync();
            var expected = row.GetProperty("exit_code");
            Assert.Equal(
                (Text(row, "name"), expected.ValueKind == JsonValueKind.Null ? 0 : expected.GetInt32(), Here(Text(row, "stdout")!), Text(row, "stderr")),
                (Text(row, "name"), status, said, Regex.Replace(errors, @"^proxy listening on http://localhost:\d+\n", "")));
            var created = row.GetProperty("ran").GetProperty("created");
            var asked = Assert.Single(desk.Asked);
            Assert.Equal(
                (Text(created, "display_name"), created.GetProperty("target_port").GetInt32(), "http", "Bearer " + Text(created, "token")),
                (Text(asked.Body, "display_name"), asked.Body.GetProperty("local_port").GetInt32(), Text(asked.Body, "tunnel_type"), asked.Token));
            if (!row.GetProperty("ran").TryGetProperty("inspect", out var ran)) continue;
            Assert.Equal((new Uri(Text(ran, "ws_endpoint")!.Replace("elsewhere.example", "x", StringComparison.Ordinal)).AbsolutePath, "Bearer worker-token"), Assert.Single(desk.Sockets));
        }
    }

    [Fact]
    public void Bodies_and_lines_are_shown_as_the_reference_shows_them()
    {
        Assert.Equal(HttpTraffic.BinaryTypes, Golden("httpproxy_golden.json", "binary_types").EnumerateArray().Select(one => one.GetString()!));
        Assert.Equal(HttpTraffic.BodyMaxBytes, Golden("httpproxy_golden.json", "body_max_bytes").GetInt32());
        foreach (var row in Rows("httpproxy_golden.json", "bodies", 25))
        {
            var encoded = row.GetProperty("encoded");
            var body = encoded.TryGetProperty("body_b64", out var held) ? Convert.FromBase64String(held.GetString()!) : new byte[row.GetProperty("size").GetInt32()];
            var told = new Dictionary<string, object?>();
            HttpTraffic.AddBody(told, body, Text(row, "content_type")!);
            Assert.True(JsonElement.DeepEquals(encoded, JsonSerializer.SerializeToElement(told)), Text(row, "name"));
        }

        foreach (var row in Rows("httpproxy_golden.json", "logs", 22))
        {
            var status = row.GetProperty("status").ValueKind == JsonValueKind.Null ? (int?)null : row.GetProperty("status").GetInt32();
            var took = row.GetProperty("duration_ms").ValueKind == JsonValueKind.Null ? (double?)null : row.GetProperty("duration_ms").GetDouble();
            Assert.Equal(Text(row, "line"), HttpTraffic.LogLine(Text(row, "method")!, Text(row, "url")!, status, took, row.GetProperty("body_size").GetInt32()));
        }

        foreach (var row in Rows("security_inspect_golden.json", "log_lines", 10))
            Assert.Equal(Text(row, "line"), HttpTraffic.LogLine(Text(row, "method")!, Text(row, "url")!, 200, 1, 0));
    }

    [Fact]
    public async Task Decisions_are_read_and_waited_for_as_in_the_reference()
    {
        var denied = Rows("intercept_golden.json", "denylist", 17).Select(one => one.GetString()!).ToDictionary(one => one, _ => "x");
        Assert.Empty(InterceptHeaders.SanitizeHeaders(denied).Cleaned);
        foreach (var row in Rows("intercept_golden.json", "parsed", 27))
        {
            var message = Uterm.ControlChannel.ControlChannelCodec.JsonElementToDictionary(row.GetProperty("message"));
            AssertSame(row, InterceptHeaders.ParseActionMessage(message));
        }

        foreach (var row in Rows("intercept_golden.json", "gates", 6))
        {
            var given = row.GetProperty("given");
            var gate = new InterceptGate(given.GetProperty("timeout_s").GetDouble(), Text(given, "timeout_action")!);
            Assert.Equal(
                (row.GetProperty("enabled").GetBoolean(), row.GetProperty("inspect_enabled").GetBoolean(), row.GetProperty("timeout_s").GetDouble(), Text(row, "timeout_action"), row.GetProperty("pending_count").GetInt32()),
                (gate.Enabled, gate.InspectEnabled, gate.TimeoutS, gate.TimeoutAction, gate.PendingCount));
        }

        foreach (var row in Rows("intercept_golden.json", "flows", 6))
        {
            var name = Text(row, "name")!;
            var gate = new InterceptGate(1, "drop");
            var waiting = Enumerable.Range(0, row.GetProperty("pending_while_waiting").GetInt32()).Select(n => gate.AwaitDecisionAsync($"r{n}")).ToList();
            Assert.Equal(waiting.Count, gate.PendingCount);
            var isResolved = name switch
            {
                "everything released at once" or "releasing nothing" => gate.CancelAll("drop") == waiting.Count,
                "nothing arriving before the timeout" => false,
                _ => gate.Resolve("r0", new InterceptDecision { Action = "drop" }),
            };
            if (name.StartsWith("a second", StringComparison.Ordinal)) Assert.False(gate.Resolve("r0", new InterceptDecision()));
            Assert.Equal((name, row.GetProperty("resolved").GetBoolean()), (name, isResolved));
            foreach (var decision in await Task.WhenAll(waiting)) AssertSame(row, decision);
            Assert.Equal(0, gate.PendingCount);
        }
    }

    private static void AssertSame(JsonElement row, InterceptDecision one) => Assert.True(JsonElement.DeepEquals(row.GetProperty("decision"), JsonSerializer.SerializeToElement(new
    {
        action = one.Action,
        headers = one.Headers,
        body = one.Body is null ? null : Convert.ToBase64String(one.Body),
    })), Text(row, "name"));

    // --- a target, the proxy before it, and a viewer ---

    private sealed class Inspected : IAsyncDisposable
    {
        private readonly WebApplication _target;
        private readonly HttpInspectProxy _proxy;
        private readonly ConcurrentQueue<TunnelFrame> _sent = new();
        private readonly HttpClient _http = new(new SocketsHttpHandler { UseProxy = false, UseCookies = false, AllowAutoRedirect = false });

        private Inspected(WebApplication target, InterceptGate gate)
        {
            _target = target;
            TargetPort = new Uri(target.Urls.Single()).Port;
            _proxy = new HttpInspectProxy(
                TargetPort,
                gate,
                frame =>
                {
                    if (IsLost) throw new InvalidOperationException("there is no tunnel");
                    _sent.Enqueue(TunnelCodec.DecodeFrame(frame));
                    return Task.CompletedTask;
                },
                Lines.Enqueue);
        }

        internal bool IsLost { get; set; }

        internal int TargetPort { get; }

        internal ConcurrentQueue<string> Lines { get; } = new();

        internal ConcurrentQueue<(string Target, string Headers, string Body)> Seen { get; } = new();

        internal HttpInspectProxy Proxy => _proxy;

        internal static async Task<Inspected> StartAsync(RequestDelegate answer, InterceptGate? gate = null)
        {
            var builder = WebApplication.CreateSlimBuilder();
            builder.Logging.ClearProviders();
            builder.WebHost.ConfigureKestrel(kestrel =>
            {
                kestrel.Listen(IPAddress.Loopback, 0);
                kestrel.ResponseHeaderEncodingSelector = _ => Encoding.Latin1;
            });
            var target = builder.Build();
            Inspected? one = null;
            target.Run(async context =>
            {
                using var reader = new StreamReader(context.Request.Body, Encoding.UTF8);
                one!.Seen.Enqueue((
                    context.Features.GetRequiredFeature<IHttpRequestFeature>().RawTarget,
                    string.Join('\n', context.Request.Headers.Select(line => $"{line.Key.ToLowerInvariant()}: {line.Value}").Order(StringComparer.Ordinal)),
                    await reader.ReadToEndAsync()));
                await answer(context);
            });
            await target.StartAsync();
            one = new Inspected(target, gate ?? new InterceptGate());
            await one._proxy.StartAsync();
            await one._proxy.OpenAsync();
            return one;
        }

        internal async Task<HttpResponseMessage> AskAsync(string path, string method = "GET", string? body = null, params (string Name, string Value)[] headers)
        {
            using var request = new HttpRequestMessage(new HttpMethod(method), new Uri($"http://127.0.0.1:{_proxy.Port}{path}", new UriCreationOptions { DangerousDisablePathAndQueryCanonicalization = true }));
            if (body is not null) request.Content = new ByteArrayContent(Encoding.UTF8.GetBytes(body));
            foreach (var (name, value) in headers)
            {
                if (!request.Headers.TryAddWithoutValidation(name, value)) request.Content!.Headers.TryAddWithoutValidation(name, value);
            }

            return await _http.SendAsync(request).WaitAsync(RunningCommand.Soon);
        }

        internal string Said(byte channel) => Encoding.UTF8.GetString([.. _sent.Where(one => one.Channel == channel).SelectMany(one => one.Payload)]);

        internal List<JsonElement> Events(string? type = null) =>
            _sent.Where(one => one.Channel == TunnelProtocol.ChannelHttp).Select(one => JsonDocument.Parse(one.Payload).RootElement)
                .Where(one => type is null || Text(one, "type") == type).ToList();

        internal async Task<JsonElement> EventAsync(string type, int count = 1)
        {
            using var limit = new CancellationTokenSource(RunningCommand.Soon);
            while (Events(type).Count < count) await Task.Delay(5, limit.Token);
            return Events(type)[count - 1];
        }

        internal Task OrderAsync(object order) => _proxy.TakeAsync([TunnelProtocol.ChannelHttp, 0, .. JsonSerializer.SerializeToUtf8Bytes(order)]);

        public async ValueTask DisposeAsync()
        {
            _http.Dispose();
            await _proxy.DisposeAsync();
            await _target.DisposeAsync();
        }
    }

    private static readonly RequestDelegate Ok = context => context.Response.WriteAsync("ok");

    private static string B64(string text) => Convert.ToBase64String(Encoding.UTF8.GetBytes(text));

    [Fact]
    public async Task What_is_asked_and_answered_is_passed_on_and_shown()
    {
        await using var one = await Inspected.StartAsync(context =>
        {
            context.Response.StatusCode = 201;
            context.Features.GetRequiredFeature<IHttpResponseFeature>().ReasonPhrase = "Made";
            context.Response.Headers.SetCookie = new[] { "a=1", "b=2" };
            context.Response.Headers["X-Name"] = "\u00e9";
            context.Response.Headers.Connection = "x-mine";
            context.Response.Headers["x-mine"] = "1";
            context.Response.ContentType = "text/plain";
            return context.Response.WriteAsync("answer");
        });
        Assert.Equal($$"""{"type":"open","channel":3,"tunnel_type":"http","local_port":{{one.TargetPort}}}""", one.Said(TunnelProtocol.ChannelControl));
        using var answer = await one.AskAsync(
            "/a%3Fb?c=%20d", "POST", "{}", ("Content-Type", "application/json"), ("X-Two", "2"), ("Connection", "X-Gone"), ("X-Gone", "1"), ("TE", "gzip"));
        Assert.Equal((201, "Made", "answer"), ((int)answer.StatusCode, answer.ReasonPhrase, await answer.Content.ReadAsStringAsync()));
        Assert.Equal(["a=1", "b=2"], answer.Headers.GetValues("Set-Cookie"));
        Assert.False(answer.Headers.Contains("x-mine"));
        Assert.Equal(6, answer.Content.Headers.ContentLength);
        var seen = Assert.Single(one.Seen);
        Assert.Equal(
            ("/a%3Fb?c=%20d", $"content-length: 2\ncontent-type: application/json\nhost: 127.0.0.1:{one.TargetPort}\nx-two: 2", "{}"),
            seen);

        var state = await one.EventAsync("http_intercept_state");
        Assert.Equal("""{"type":"http_intercept_state","enabled":false,"inspect_enabled":true,"timeout_s":30,"timeout_action":"forward"}""", state.GetRawText());
        var asked = await one.EventAsync("http_req");
        Assert.Equal(
            ("r1", "POST", "/a%3Fb?c=%20d", false, 2, B64("{}")),
            (Text(asked, "id"), Text(asked, "method"), Text(asked, "url"), asked.GetProperty("intercepted").GetBoolean(), asked.GetProperty("body_size").GetInt32(), Text(asked, "body_b64")));
        Assert.Equal(("2", "1"), (Text(asked.GetProperty("headers"), "x-two"), Text(asked.GetProperty("headers"), "x-gone")));
        Assert.InRange(asked.GetProperty("ts").GetDouble(), DateTimeOffset.UtcNow.ToUnixTimeSeconds() - 60, DateTimeOffset.UtcNow.ToUnixTimeSeconds() + 60);
        var answered = await one.EventAsync("http_res");
        Assert.Equal(
            ("r1", 201, "Made", 6, B64("answer")),
            (Text(answered, "id"), answered.GetProperty("status").GetInt32(), Text(answered, "status_text"), answered.GetProperty("body_size").GetInt32(), Text(answered, "body_b64")));
        Assert.Equal(("a=1, b=2", "\u00e9"), (Text(answered.GetProperty("headers"), "set-cookie"), Text(answered.GetProperty("headers"), "x-name")));
        Assert.Equal("\u2192 POST /a%3Fb (2B)", one.Lines.First());
        Assert.Matches(@"^\u2190 201 POST /a%3Fb \(\d+ms, 6B\)$", one.Lines.Last());
        Assert.Equal(string.Concat(one.Lines.Select(line => line + "\n")), one.Said(TunnelProtocol.ChannelData));
    }

    private static byte[] Packed(string text, Func<Stream, Stream> pack) => Packed(Encoding.UTF8.GetBytes(text), pack);

    private static byte[] Packed(byte[] plain, Func<Stream, Stream> pack)
    {
        using var held = new MemoryStream();
        using (var stream = pack(held)) stream.Write(plain);
        return held.ToArray();
    }

    [Fact]
    public async Task Encoded_answers_are_decoded_and_those_that_cannot_be_stay_as_they_are()
    {
        static Stream Gzip(Stream to) => new GZipStream(to, CompressionLevel.Fastest);
        static Stream Brotli(Stream to) => new BrotliStream(to, CompressionLevel.Fastest);
        var plain = Encoding.UTF8.GetBytes("plain");
        var encoded = new (string Name, byte[] Sent, bool IsRead)[]
        {
            ("gzip", Packed("plain", Gzip), true),
            ("x-gzip", Packed("plain", Gzip), true),
            ("br", Packed("plain", Brotli), true),
            ("deflate", Packed("plain", to => new ZLibStream(to, CompressionLevel.Fastest)), true),
            ("identity, deflate", Packed("plain", to => new DeflateStream(to, CompressionLevel.Fastest)), true),
            ("GZIP, br", Packed(Packed("plain", Gzip), Brotli), true),
            ("gzip", plain, false),
            ("unknown", plain, false),
            ("br,br,br,br,br", plain, false),
        };
        await using var one = await Inspected.StartAsync(async context =>
        {
            var (name, sent, _) = encoded[int.Parse(context.Request.Path.Value![1..])];
            context.Response.Headers.ContentEncoding = name;
            await context.Response.Body.WriteAsync(sent);
        });
        for (var at = 0; at < encoded.Length; at++)
        {
            using var answer = await one.AskAsync($"/{at}");
            Assert.Equal((encoded[at].Name, "plain"), (encoded[at].Name, await answer.Content.ReadAsStringAsync()));
            Assert.Equal(encoded[at].IsRead ? "" : encoded[at].Name, string.Join(",", answer.Content.Headers.NonValidated.Where(line => line.Key == "Content-Encoding").Select(line => line.Value.ToString())));
            Assert.Equal(B64("plain"), Text(await one.EventAsync("http_res", at + 1), "body_b64"));
        }

        Assert.Null(HttpTraffic.Decoded(Packed(new string('x', 101), Gzip), "gzip", 100));
        Assert.Empty(HttpTraffic.Decoded([], "gzip", 100)!);
    }

    [Fact]
    public async Task It_answers_itself_when_the_target_does_not()
    {
        await using var one = await Inspected.StartAsync(context =>
        {
            context.Abort();
            return Task.CompletedTask;
        });
        using (var answer = await one.AskAsync("/broken"))
        {
            Assert.Equal(502, (int)answer.StatusCode);
            Assert.StartsWith("Bad Gateway: ", await answer.Content.ReadAsStringAsync(), StringComparison.Ordinal);
        }

        // One that says how long it will be, and is refused for it.
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, one.Proxy.Port);
        await client.GetStream().WriteAsync("POST / HTTP/1.1\r\nHost: h\r\nConnection: close\r\nContent-Length: 99999999999\r\n\r\n"u8.ToArray());
        using var reader = new StreamReader(client.GetStream());
        Assert.StartsWith("HTTP/1.1 413 ", await reader.ReadLineAsync().WaitAsync(RunningCommand.Soon), StringComparison.Ordinal);
        Assert.Empty(one.Events("http_res"));
        Assert.Single(one.Events("http_req"));
    }

    [Theory]
    [InlineData("/a?", "/a")]
    [InlineData("/a??", "/a??")]
    [InlineData("//elsewhere/x", "//elsewhere/x")]
    public async Task It_asks_the_target_for_what_it_is_asked(string path, string target)
    {
        await using var one = await Inspected.StartAsync(Ok);
        (await one.AskAsync(path)).Dispose();
        Assert.Equal(target, Assert.Single(one.Seen).Target);
    }

    // --- who decides ---

    private static InterceptGate Holding(double seconds = 30, string action = "forward") => new(seconds, action) { Enabled = true };

    [Fact]
    public async Task A_request_is_held_until_somebody_decides()
    {
        await using var one = await Inspected.StartAsync(Ok, Holding());
        var asking = one.AskAsync("/", "POST", "old", ("x-a", "1"));
        Assert.True((await one.EventAsync("http_req")).GetProperty("intercepted").GetBoolean());
        foreach (var nothing in new byte[][] { [], [3], [2, 0, 1], [3, 0, 0xff], "{"u8.ToArray(), "[]"u8.ToArray(), """{"type":"other"}"""u8.ToArray(), """{"type":5}"""u8.ToArray() })
            await one.Proxy.TakeAsync(nothing);
        await one.OrderAsync(new { type = "http_action", id = "r9", action = "forward" });
        await one.OrderAsync(new { type = "http_action" });
        Assert.False(asking.IsCompleted);
        await one.OrderAsync(new { type = "http_action", id = "r1", action = "modify", headers = new Dictionary<string, string> { ["x-b"] = "2", ["Host"] = "evil" }, body_b64 = B64("newer") });
        (await asking).Dispose();
        Assert.Equal(("/", $"content-length: 5\nhost: 127.0.0.1:{one.TargetPort}\nx-b: 2", "newer"), Assert.Single(one.Seen));

        // What is not changed stays.
        asking = one.AskAsync("/", "POST", "old", ("x-a", "1"));
        await one.EventAsync("http_req", 2);
        await one.OrderAsync(new { type = "http_action", id = "r2", action = "modify", body_b64 = "?" });
        await one.OrderAsync(new { type = "http_action", id = "r2", action = "forward" });
        (await asking).Dispose();
        Assert.Equal(("/", $"content-length: 3\nhost: 127.0.0.1:{one.TargetPort}\nx-a: 1", "old"), one.Seen.Last());
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_request_is_dropped_when_somebody_says_so_or_time_does(bool isSaid)
    {
        await using var one = await Inspected.StartAsync(Ok, Holding(1, "drop"));
        var asking = one.AskAsync("/");
        await one.EventAsync("http_req");
        await one.OrderAsync(new { type = "http_intercept_toggle" });
        await one.OrderAsync(new { type = "http_inspect_toggle", enabled = 0 });
        await one.OrderAsync(new { type = "http_action", id = "r1", action = "other" });
        await one.OrderAsync(new { type = "http_action", id = "r1", action = "modify", body_b64 = "?" });
        if (isSaid) await one.OrderAsync(new { type = "http_action", id = "r1", action = "drop" });
        using var answer = await asking;
        Assert.Equal((502, "Request dropped by interceptor"), ((int)answer.StatusCode, await answer.Content.ReadAsStringAsync()));
        Assert.Empty(one.Seen);
        var told = await one.EventAsync("http_res");
        Assert.Equal(("r1", 502, "Dropped", 0), (Text(told, "id"), told.GetProperty("status").GetInt32(), Text(told, "status_text"), told.GetProperty("body_size").GetInt32()));
    }

    [Fact]
    public async Task All_are_let_go_when_holding_is_turned_off_and_nothing_is_shown_when_that_is()
    {
        await using var one = await Inspected.StartAsync(Ok, Holding());
        var asking = one.AskAsync("/");
        await one.EventAsync("http_req");
        await one.OrderAsync(new { type = "http_intercept_toggle", enabled = false });
        (await asking).Dispose();
        await one.OrderAsync(new { type = "http_intercept_toggle", enabled = true });
        await one.Proxy.TakeAsync("""{"type":"http_inspect_toggle","enabled":false}"""u8.ToArray());
        Assert.Equal([(true, true), (false, true), (true, true), (false, false)], States());
        var shown = one.Events().Count;
        (await one.AskAsync("/")).Dispose();
        await one.OrderAsync(new { type = "http_inspect_toggle", enabled = true });
        Assert.Equal((false, true), States()[^1]);
        Assert.Equal(shown + 1, one.Events().Count);

        List<(bool, bool)> States() => one.Events("http_intercept_state").Select(state => (state.GetProperty("enabled").GetBoolean(), state.GetProperty("inspect_enabled").GetBoolean())).ToList();
    }

    [Fact]
    public async Task Without_a_tunnel_all_goes_on()
    {
        await using var one = await Inspected.StartAsync(Ok, Holding());
        var asking = one.AskAsync("/");
        await one.EventAsync("http_req");
        one.IsLost = true;
        one.Proxy.LetGo();
        (await asking).Dispose();
        (await one.AskAsync("/")).Dispose();
        Assert.Equal(2, one.Seen.Count);
    }

    // --- the command ---

    [Fact]
    public async Task The_command_shows_the_traffic_of_a_port_until_the_tunnel_ends()
    {
        await using var target = await Inspected.StartAsync(Ok);
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = new RunningCommand("inspect", $"{target.TargetPort}", "-s", desk.Url, "--token", "t", "--intercept", "--intercept-timeout=60");
        await command.SaysAsync("proxy listening on ");
        Assert.Contains("\n  Intercept: ON (timeout: 60.0s, action: forward)\n", command.Out, StringComparison.Ordinal);
        var far = await desk.Opened;
        var port = int.Parse(Regex.Match(command.Err, @"localhost:(\d+)").Groups[1].Value);
        using var http = new HttpClient(new SocketsHttpHandler { UseProxy = false });
        var asking = http.GetStringAsync($"http://127.0.0.1:{port}/x");
        await far.UntilAsync(one => one.Said(TunnelProtocol.ChannelHttp).Contains("\"http_req\"", StringComparison.Ordinal));
        await far.SendAsync(TunnelProtocol.ChannelHttp, """{"type":"http_action","id":"r1","action":"forward"}""");
        Assert.Equal("ok", await asking);
        await command.SaysAsync("\u2190 200 GET /x (");
        asking = http.GetStringAsync($"http://127.0.0.1:{port}/y");
        await command.SaysAsync("\u2192 GET /y (0B)");
        await far.CloseAsync();
        // What was held goes on.
        Assert.Equal("ok", await asking);
        var (status, _, errors) = await command.EndAsync();
        Assert.Equal(1, status);
        Assert.EndsWith("error: the server has ended the tunnel\n", errors, StringComparison.Ordinal);
    }

    [Fact]
    public async Task It_says_when_it_cannot_listen()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        using var taken = new TcpListener(IPAddress.Loopback, 0);
        taken.Start();
        var (status, _, errors) = RunningCommand.Until("Press", "inspect", "80", "-s", desk.Url, "--token", "t", "--listen-port", $"{((IPEndPoint)taken.LocalEndpoint).Port}");
        Assert.Equal(1, status);
        Assert.Contains("address already in use", errors, StringComparison.OrdinalIgnoreCase);
    }
}
