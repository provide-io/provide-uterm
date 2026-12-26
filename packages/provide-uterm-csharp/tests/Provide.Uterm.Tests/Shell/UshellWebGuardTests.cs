//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Shell;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Shell;

/// <summary>Where <c>fetch</c>, <c>render</c> and <c>cast</c> may go, against <c>ushellegress_golden.json</c>.</summary>
public sealed class UshellWebGuardTests
{
    private const string Corpus = "ushellegress_golden.json";

    private sealed class Names : IHostResolver
    {
        public static IPAddress[] Lookup(string host) => Golden(Corpus, "hosts").TryGetProperty(host, out var found)
            ? [.. found.EnumerateArray().Select(one => IPAddress.Parse(one.GetString()!))]
            : throw new SocketException((int)SocketError.HostNotFound);

        public Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default) =>
            Task.FromResult<IReadOnlyList<IPAddress>>(Lookup(host));
    }

    /// <summary>One connection to a server that has the recorded pages, or to a proxy that fetches them.</summary>
    private sealed class Page(Action<string> asked) : MemoryStream
    {
        private readonly TaskCompletionSource<MemoryStream> _answer = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private string _request = "";

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            _request += Encoding.ASCII.GetString(buffer.Span);
            if (_request.Contains("\r\n\r\n", StringComparison.Ordinal) && !_answer.Task.IsCompleted)
            {
                var target = _request.Split(' ')[1];
                var host = _request.Split("Host: ")[1].Split("\r\n")[0];
                var url = target.StartsWith('/') ? $"http://{host}{target}" : target;
                asked(url);
                _answer.SetResult(new MemoryStream(Encoding.UTF8.GetBytes(Answer(url))));
            }

            return ValueTask.CompletedTask;
        }

        private static string Answer(string url)
        {
            if (!Golden(Corpus, "pages").TryGetProperty(url, out var page))
            {
                return "HTTP/1.1 404 Not Found\r\nContent-Length: 12\r\n\r\nnothing here";
            }

            var (body, location) = (Text(page, "body")!, Text(page, "location"));
            return $"HTTP/1.1 {page.GetProperty("status")} So\r\nContent-Length: {body.Length}\r\n"
                + (location is null ? "" : $"Location: {location}\r\n") + $"\r\n{body}";
        }

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default) =>
            await (await _answer.Task.WaitAsync(cancellationToken)).ReadAsync(buffer, cancellationToken);
    }

    [Fact]
    public async Task A_line_goes_where_the_references_does()
    {
        var saved = EgressGuard.ResolveHostAsync;
        EgressGuard.ResolveHostAsync = (host, _) => Task.FromResult(Names.Lookup(host));
        try
        {
            foreach (var row in Rows(Corpus, "rows", 43))
            {
                var (name, proxy) = (Text(row, "name")!, Text(row, "proxy"));
                var dialled = new List<string>();
                using var web = UshellWebGuard.ClientFor(
                    new SecurityConfig
                    {
                        UshellBlockPrivateAddresses = row.GetProperty("block").ValueKind == JsonValueKind.True,
                        EgressProxyUrl = proxy is null ? null : EgressProxy.Parse(proxy),
                    },
                    new Names(),
                    (to, _) => Task.FromResult<Stream>(new Page(url => dialled.Add($"{(proxy is null ? "address" : "proxy")} {to.Address} {url}"))));

                // Off, the shell asks by itself.
                var recorded = row.GetProperty("dialled");
                Assert.Equal((name, recorded.ValueKind == JsonValueKind.Null), (name, web is null));
                if (web is null) continue;

                var result = await new CommandDispatcher(client: web, renderImage: (_, _, _, _) => (["never"], 1)).DispatchAsync(Text(row, "line")!);

                Assert.Equal(
                    (name, string.Join('\n', recorded.EnumerateArray().Select(one =>
                        string.Join(' ', one.EnumerateObject().Select(part => part.Name == "url" ? part.Value.GetString() : $"{part.Name} {part.Value}"))))),
                    (name, string.Join('\n', dialled)));
                if (name == "a recording")
                {
                    Assert.Contains("hi", string.Concat(result.Animated!.Frames), StringComparison.Ordinal);
                    continue;
                }

                Assert.Equal((name, Text(row, "output")), (name, string.Concat(result.Text)));
            }
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }
    }

    /// <summary>The setting reaches the shell of a hosted session, and not only the class above.</summary>
    [Fact]
    public async Task A_hosted_ushell_is_kept_off_the_server_itself()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Security.UshellBlockPrivateAddresses = true;
                config.Sessions[^1].ConnectorType = "ushell";
                config.Sessions[^1].InputMode = "open";
            },
        });
        using var http = server.Http(server.AdminToken);
        Assert.True((await http.PostAsync($"/api/sessions/{C100Server.Session}/connect", null)).IsSuccessStatusCode);
        var browser = await server.BrowserAsync(server.AdminToken);
        await browser.SendAsync(
            Encoding.UTF8.GetBytes($"fetch {server.BaseUrl}/healthz\r"), WebSocketMessageType.Text, true, CancellationToken.None);

        var (shown, decoder) = ("", new ControlFrameDecoder());
        while (!shown.Contains("error:", StringComparison.Ordinal) && !shown.Contains("HTTP 200", StringComparison.Ordinal))
        {
            var message = await C100Server.NextMessageAsync(browser) ?? throw new IOException("the viewer was sent away");
            shown += string.Concat(decoder.Feed(message).Select(chunk => chunk switch
            {
                DataChunk data => data.Data,
                ControlChunk { Control: var control } when control["type"] is "term" => control["data"],
                _ => "",
            }));
        }

        Assert.Contains(UshellWebGuard.Refusal, shown, StringComparison.Ordinal);
    }
}
