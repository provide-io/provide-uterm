//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Cli;

namespace Provide.Uterm.Tests.Cli;

/// <summary>The browser terminal <c>uterm proxy --frontend-dir</c> serves beside its WebSocket.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliProxyPageTests : IDisposable
{
    private const string Manifest = """
        {
            "terminal.html": {"file": "assets/page.js", "css": ["assets/page-A.css", "assets/page-B.css"]},
            "src/terminal.ts": {"file": "assets/terminal_script-A.js"}
        }
        """;

    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(10);

    private readonly string _root = Directory.CreateTempSubdirectory("uterm-proxy-page-").FullName;

    public void Dispose() => Directory.Delete(_root, recursive: true);

    private string Frontend(params (string Name, string Text)[] files)
    {
        var site = Path.Combine(_root, Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(site);
        foreach (var (name, text) in files)
        {
            var path = Path.Combine(site, name);
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path, text);
        }

        return site;
    }

    /// <summary>What a command wrote so far, readable while it runs.</summary>
    private sealed class Shown : StringWriter
    {
        private readonly TaskCompletionSource<Uri> _page = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public Task<Uri> Page => _page.Task;

        public override void WriteLine(string? value)
        {
            base.WriteLine(value);
            if (Regex.Match(value ?? "", @"^  terminal   (http://127\.0\.0\.1:[1-9]\d*/)$") is { Success: true } line)
            {
                _page.TrySetResult(new Uri(line.Groups[1].Value));
            }
        }
    }

    /// <summary>Runs <c>uterm proxy</c> as the command does, for as long as <paramref name="body"/> takes.</summary>
    private static async Task WithProxy(string frontend, string path, Func<Uri, Task> body, int remotePort = 23)
    {
        var stop = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var saved = Root.WaitForCancel;
        Root.WaitForCancel = () => stop.Task.GetAwaiter().GetResult();
        var o = new Shown();
        var e = new StringWriter();
        string[] args =
        [
            "proxy", "127.0.0.1", remotePort.ToString(), "--bind", "127.0.0.1", "--port", "0", "--path", path,
            "--frontend-dir", frontend,
        ];
        var run = Task.Run(() => Root.Execute(args, o, e));
        try
        {
            var first = await Task.WhenAny(o.Page, run).WaitAsync(Limit);
            Assert.True(first == o.Page, $"no page was announced: {o} {e}");
            await body(await o.Page);
        }
        finally
        {
            stop.TrySetResult();
            Assert.Equal(0, await run.WaitAsync(Limit));
            Root.WaitForCancel = saved;
        }
    }

    [Fact]
    public async Task The_front_page_opens_a_terminal_on_the_path()
    {
        string[] names = ["assets/page-A.css", "assets/page-B.css", "assets/terminal_script-A.js"];
        var files = names.Select(name => (name, name)).Append(("vanilla-manifest.json", Manifest)).ToArray();
        await WithProxy(Frontend(files), "/ws/</script>'\"&", async url =>
        {
            using var http = new HttpClient { BaseAddress = url };
            var response = await http.GetAsync("/");
            Assert.Equal("text/html; charset=utf-8", response.Content.Headers.ContentType!.ToString());
            var page = await response.EnsureSuccessStatusCode().Content.ReadAsStringAsync();
            foreach (var part in new[]
                     {
                         "<title>uterm \u2014 127.0.0.1:23</title>",
                         "<link rel='stylesheet' href='/static/assets/page-A.css'>",
                         "<link rel='stylesheet' href='/static/assets/page-B.css'>",
                         "/lib/xterm.js'",
                         "/lib/addon-fit.js'",
                         "<script type='module' src='/static/assets/terminal_script-A.js'></script>",
                         "<div id='app'></div>",
                         // As data: it neither ends the element nor the string it is in.
                         @"""wsUrl"":""/ws/\u003C/script\u003E\u0027\u0022\u0026""",
                     })
            {
                Assert.Contains(part, page, StringComparison.Ordinal);
            }

            // Every file the page loads from here is there.
            foreach (var name in names)
            {
                Assert.Equal(name, await http.GetStringAsync("/static/" + name));
            }
        });
    }

    [Theory]
    [InlineData("/ws/terminal")]
    [InlineData("/")]
    public async Task The_socket_is_served_beside_the_page(string path)
    {
        using var remote = new TcpListener(IPAddress.Loopback, 0);
        remote.Start();
        var accept = remote.AcceptTcpClientAsync();
        await WithProxy(
            Frontend((".vite/vanilla-manifest.json", Manifest)),
            path,
            async url =>
            {
                using var http = new HttpClient { BaseAddress = url };
                Assert.Contains("uterm-terminal", await http.GetStringAsync("/"), StringComparison.Ordinal);

                using var ws = new ClientWebSocket();
                await ws.ConnectAsync(new Uri($"ws://127.0.0.1:{url.Port}{path}"), CancellationToken.None).WaitAsync(Limit);
                using var peer = await accept.WaitAsync(Limit);
                await peer.GetStream().WriteAsync("READY"u8.ToArray());
                var buffer = new byte[64];
                var got = await ws.ReceiveAsync(buffer, CancellationToken.None).WaitAsync(Limit);
                Assert.Equal("READY", Encoding.UTF8.GetString(buffer, 0, got.Count));
            },
            ((IPEndPoint)remote.LocalEndpoint).Port);
    }

    [Fact]
    public async Task The_frontend_is_below_static_and_nothing_else_is()
    {
        var root = Frontend(("site/vanilla-manifest.json", Manifest), ("site/assets/a b.js", "script"), ("secret", "secret"));
        await WithProxy(Path.Combine(root, "site"), "/ws/terminal", async url =>
        {
            using var http = new HttpClient { BaseAddress = url };
            var file = await http.GetAsync("/static/assets/a%20b.js");
            Assert.Equal("text/javascript", file.Content.Headers.ContentType!.MediaType);
            Assert.Equal("script", await file.EnsureSuccessStatusCode().Content.ReadAsStringAsync());
            foreach (var path in new[]
                     {
                         "/static/%2e%2e/secret", "/static/..%2fsecret", "/static/none.js", "/static/", "/static/assets/",
                         "/assets/a%20b.js", "/other",
                     })
            {
                var answer = await http.GetAsync(path);
                Assert.Equal((path, HttpStatusCode.NotFound), (path, answer.StatusCode));
                Assert.DoesNotContain("secret", await answer.Content.ReadAsStringAsync(), StringComparison.Ordinal);
            }
        });
    }

    [Theory]
    [InlineData(null)]
    [InlineData("{}")]
    [InlineData("[]")]
    [InlineData("nonsense")]
    [InlineData("""{"src/terminal.ts": {"css": []}}""")]
    public void A_directory_without_the_terminal_is_refused_at_once(string? manifest)
    {
        var directory = manifest is null ? Frontend() : Frontend(("vanilla-manifest.json", manifest));
        var o = new StringWriter();
        var e = new StringWriter();
        string[] args = ["proxy", "127.0.0.1", "23", "--bind", "127.0.0.1", "--port", "0", "--frontend-dir", directory];
        Assert.Equal((1, ""), (Root.Execute(args, o, e), o.ToString()));
        Assert.Contains("no terminal page in " + directory, e.ToString(), StringComparison.Ordinal);
    }
}
