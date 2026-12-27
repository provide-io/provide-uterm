//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.IO.Compression;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.TunnelClient;

/// <summary>
/// What <c>uterm inspect</c> forwards, against security_inspect_golden.json and
/// over real sockets. This port prints no line per request, so the corpus's
/// log_lines have nothing to replay against.
/// </summary>
public sealed class InspectForwardingGoldenTests
{
    [Fact]
    public async Task Only_known_action_objects_change_inspection_state_or_release_a_request()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "inspect_actions.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing inspect action corpus");
        using var corpus = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(directory.FullName, "spec", "inspect_actions.json")));
        Assert.Equal(46, corpus.RootElement.GetArrayLength());
        foreach (var row in corpus.RootElement.EnumerateArray())
        {
            var text = Encoding.UTF8.GetBytes(row.GetProperty("text").GetString()!);
            foreach (var message in new[] { text, TunnelCodec.EncodeFrame(TunnelProtocol.ChannelHttp, text) })
            {
                var gate = new InterceptGate { Enabled = true };
                var replies = 0;
                await using var proxy = new HttpInspectProxy(0, gate, _ =>
                {
                    replies++;
                    return Task.CompletedTask;
                }, _ => { });
                var pending = gate.AwaitDecisionAsync("r1");
                await proxy.TakeAsync(message);
                var accepted = replies == 1 || gate.PendingCount == 0;
                if (!row.GetProperty("accept").GetBoolean())
                {
                    Assert.True(gate.Enabled && gate.InspectEnabled);
                    Assert.False(pending.IsCompleted);
                    await proxy.TakeAsync("""{"type":"http_action","id":"r1","action":"drop"}"""u8.ToArray());
                    Assert.Equal("drop", (await pending).Action);
                }
                gate.CancelAll("forward");
                await pending;
                Assert.True(accepted == row.GetProperty("accept").GetBoolean(), row.ToString());
            }
        }
    }

    [Fact]
    public async Task Invalid_text_in_an_action_leaves_the_gate_alone()
    {
        var gate = new InterceptGate();
        await using var proxy = new HttpInspectProxy(0, gate, _ => Task.CompletedTask, _ => { });
        var payload = Encoding.UTF8.GetBytes("""{"type":"http_intercept_toggle","enabled":true,"id":"!"}""");
        payload[Array.IndexOf(payload, (byte)'!')] = 0xff;
        await proxy.TakeAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelHttp, payload));
        Assert.False(gate.Enabled);
    }

    private static List<JsonElement> Rows(string section, int count)
    {
        var rows = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_inspect_golden.json")))
            .RootElement.GetProperty(section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string Lines(IEnumerable<(string Name, string Value)> headers) =>
        string.Join('\n', headers.Select(h => $"{h.Name}: {h.Value}"));

    [Fact]
    public void Paths_and_headers_are_forwarded_as_the_reference_forwards_them()
    {
        // A row with no raw path is an ASGI server that kept only the decoded one;
        // the listener always has the path as it was sent.
        var paths = Rows("request_paths", 11).Where(r => r.GetProperty("raw").ValueKind != JsonValueKind.Null).ToList();
        Assert.Equal(7, paths.Count);
        foreach (var row in paths)
        {
            Assert.Equal(row.GetProperty("forwarded").GetString(), HttpInspectProxy.RequestPath(row.GetProperty("raw").GetString()!));
        }

        static List<(string, string)> Map(JsonElement map) =>
            map.EnumerateObject().Select(p => (p.Name, p.Value.GetString()!)).ToList();
        foreach (var row in Rows("request_headers", 4))
        {
            Assert.Equal(
                Lines(Map(row.GetProperty("forwarded"))),
                Lines(HttpInspectProxy.ForwardedRequestHeaders(Map(row.GetProperty("headers")))));
        }

        static List<(string, string)> Pairs(JsonElement pairs) =>
            pairs.EnumerateArray().Select(p => (p[0].GetString()!, p[1].GetString()!)).ToList();
        foreach (var row in Rows("response_headers", 6))
        {
            Assert.Equal(
                Lines(Pairs(row.GetProperty("forwarded"))),
                Lines(HttpInspectProxy.ForwardedResponseHeaders(Pairs(row.GetProperty("headers")))));
        }
    }

    /// <summary>Sends one request, as written, through the proxy to an upstream that answers as written.</summary>
    private static async Task<(string Upstream, string Client)> ExchangeAsync(string request, string head, byte[]? body = null)
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var serve = Task.Run(async () =>
        {
            using var accepted = await listener.AcceptTcpClientAsync();
            var stream = accepted.GetStream();
            var got = new StringBuilder();
            var buffer = new byte[4096];
            while (!got.ToString().Contains("\r\n\r\n", StringComparison.Ordinal))
            {
                got.Append(Encoding.Latin1.GetString(buffer, 0, await stream.ReadAsync(buffer)));
            }

            await stream.WriteAsync(Encoding.Latin1.GetBytes(head + "Connection: close\r\n\r\n"));
            await stream.WriteAsync(body ?? []);
            return got.ToString();
        });

        await using var proxy = new HttpInspectProxy(((IPEndPoint)listener.LocalEndpoint).Port, new InterceptGate(), _ => Task.CompletedTask, _ => { });
        await proxy.StartAsync();
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, proxy.Port);
        await client.GetStream().WriteAsync(
            Encoding.Latin1.GetBytes(request + $"Host: 127.0.0.1:{proxy.Port}\r\nConnection: close\r\n\r\n"));
        using var reader = new StreamReader(client.GetStream(), Encoding.Latin1);
        var answer = await reader.ReadToEndAsync().WaitAsync(TimeSpan.FromSeconds(10));
        return (await serve.WaitAsync(TimeSpan.FromSeconds(10)), answer);
    }

    [Fact]
    public async Task A_request_reaches_the_target_as_it_was_sent()
    {
        const string ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n";
        var (upstream, _) = await ExchangeAsync(
            "GET /a%3Fb/../c%2Fd?q=%23 HTTP/1.1\r\nX-Custom: 1\r\nCookie: a=1\r\nContent-Type: text/plain\r\n", ok);
        Assert.StartsWith("GET /a%3Fb/../c%2Fd?q=%23 HTTP/1.1\r\n", upstream, StringComparison.Ordinal);
        Assert.Contains("X-Custom: 1\r\n", upstream, StringComparison.Ordinal);
        Assert.Contains("Cookie: a=1\r\n", upstream, StringComparison.Ordinal);
        Assert.Contains("Content-Type: text/plain\r\n", upstream, StringComparison.Ordinal);

        // Neither form may choose another host.
        (upstream, _) = await ExchangeAsync("GET http://127.0.0.1/abs HTTP/1.1\r\n", ok);
        Assert.StartsWith("GET /abs HTTP/1.1\r\n", upstream, StringComparison.Ordinal);
    }

    [Fact]
    public async Task An_answer_comes_back_with_its_own_headers()
    {
        var (_, client) = await ExchangeAsync(
            "GET / HTTP/1.1\r\n",
            "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 2\r\n"
            + "Set-Cookie: a=1; Expires=Wed, 09 Jun 2027 10:18:14 GMT\r\nSet-Cookie: b=2\r\n",
            "hi"u8.ToArray());
        Assert.StartsWith("HTTP/1.1 302 ", client, StringComparison.Ordinal);
        Assert.Contains("Location: /next\r\n", client, StringComparison.Ordinal);
        Assert.Contains("Set-Cookie: a=1; Expires=Wed, 09 Jun 2027 10:18:14 GMT\r\n", client, StringComparison.Ordinal);
        Assert.Contains("Set-Cookie: b=2\r\n", client, StringComparison.Ordinal);
        Assert.Equal(2, client.Split("Content-Length: 2\r\n").Length);
        Assert.EndsWith("\r\n\r\nhi", client, StringComparison.Ordinal);

        using var packed = new MemoryStream();
        await using (var gzip = new GZipStream(packed, CompressionLevel.Optimal, leaveOpen: true))
        {
            await gzip.WriteAsync("plain"u8.ToArray());
        }

        (_, client) = await ExchangeAsync(
            "GET / HTTP/1.1\r\n",
            $"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {packed.Length}\r\n",
            packed.ToArray());
        Assert.DoesNotContain("Content-Encoding", client, StringComparison.OrdinalIgnoreCase);
        Assert.Contains("Content-Length: 5\r\n", client, StringComparison.Ordinal);
        Assert.EndsWith("\r\n\r\nplain", client, StringComparison.Ordinal);
    }

    [Fact]
    public async Task An_answer_to_head_keeps_the_length_it_states()
    {
        var (_, client) = await ExchangeAsync("HEAD / HTTP/1.1\r\n", "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n");
        Assert.Contains("Content-Length: 7\r\n", client, StringComparison.Ordinal);
        Assert.EndsWith("\r\n\r\n", client, StringComparison.Ordinal);
    }
}
