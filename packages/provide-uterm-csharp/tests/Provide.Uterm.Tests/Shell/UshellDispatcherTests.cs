//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using Provide.Uterm.Shell;

namespace Provide.Uterm.Tests.Shell;

public class UshellDispatcherTests
{
    private static string Join(ShellResult r) => string.Join("", r.Text);

    [Fact]
    public void Help_And_HelpDetail_And_Unknown()
    {
        var d = new CommandDispatcher();
        var help = Join(d.Dispatch("help"));
        Assert.Contains("ushell commands", help, StringComparison.Ordinal);
        Assert.Contains("fetch", help, StringComparison.Ordinal);

        var detail = Join(d.Dispatch("help kv"));
        Assert.Contains("kv list", detail, StringComparison.Ordinal);

        var missing = Join(d.Dispatch("help nosuch"));
        Assert.Contains("no help for", missing, StringComparison.Ordinal);

        var unk = Join(d.Dispatch("foobar"));
        Assert.Contains("unknown command", unk, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void Clear_Exit_PyStub_EmptyCtrlC()
    {
        var d = new CommandDispatcher();
        Assert.Contains("\x1b[2J", Join(d.Dispatch("clear")), StringComparison.Ordinal);
        Assert.Contains("Goodbye", Join(d.Dispatch("exit")), StringComparison.Ordinal);
        Assert.Contains("Goodbye", Join(d.Dispatch("quit")), StringComparison.Ordinal);

        var pyEmpty = Join(d.Dispatch("py"));
        Assert.Contains("usage: py <expr>", pyEmpty, StringComparison.Ordinal);
        var pyStub = Join(d.Dispatch("py 1+1"));
        Assert.Contains("unavailable in the Go build", pyStub, StringComparison.Ordinal);

        Assert.Equal(ShellOutput.Prompt, Join(d.Dispatch("")));
        Assert.Equal(ShellOutput.Prompt, Join(d.Dispatch("\x03")));
    }

    [Fact]
    public async Task Kv_And_Storage_WithMemoryBindings()
    {
        var kv = new MemoryKvStore();
        var storage = new MemoryShellStorage();
        storage.Put("s1", "v1");
        var env = new MemoryShellEnv(registry: kv, attrs: new Dictionary<string, string> { ["SESSION_REGISTRY"] = "KV" });
        var ctx = new ShellContext { Env = env, Storage = storage };
        var d = new CommandDispatcher(ctx);

        Assert.Contains("SESSION_REGISTRY", Join(d.Dispatch("env")), StringComparison.Ordinal);

        Assert.Contains("no keys found", Join(await d.DispatchAsync("kv list")), StringComparison.Ordinal);
        Assert.Contains("set session:a", Join(await d.DispatchAsync("kv set a hello")), StringComparison.Ordinal);
        Assert.Contains("hello", Join(await d.DispatchAsync("kv get a")), StringComparison.Ordinal);
        Assert.Contains("session:a", Join(await d.DispatchAsync("kv list")), StringComparison.Ordinal);
        Assert.Contains("deleted", Join(await d.DispatchAsync("kv delete a")), StringComparison.Ordinal);
        Assert.Contains("key not found", Join(await d.DispatchAsync("kv get a")), StringComparison.Ordinal);

        Assert.Contains("s1", Join(await d.DispatchAsync("storage list")), StringComparison.Ordinal);
        Assert.Contains("v1", Join(await d.DispatchAsync("storage get s1")), StringComparison.Ordinal);
        Assert.Contains("key not found", Join(await d.DispatchAsync("storage get missing")), StringComparison.Ordinal);
        Assert.Contains("usage: storage", Join(await d.DispatchAsync("storage")), StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public async Task Sessions_List_And_Kill()
    {
        var runtime = new MemoryDoNamespace();
        var env = new MemoryShellEnv(runtime: runtime);
        var sessions = new List<IReadOnlyDictionary<string, object?>>
        {
            new Dictionary<string, object?>
            {
                ["session_id"] = "s1",
                ["lifecycle_state"] = "ready",
                ["connector_type"] = "ushell",
                ["connected"] = true,
            },
        };
        var ctx = new ShellContext
        {
            Env = env,
            ListKvSessions = _ => Task.FromResult<IReadOnlyList<IReadOnlyDictionary<string, object?>>>(sessions),
        };
        var d = new CommandDispatcher(ctx);
        var list = Join(await d.DispatchAsync("sessions"));
        Assert.Contains("s1", list, StringComparison.Ordinal);
        Assert.Contains("live", list, StringComparison.Ordinal);

        Assert.Contains("kill signal sent", Join(await d.DispatchAsync("sessions kill s1")), StringComparison.Ordinal);
        Assert.Contains("s1", runtime.Killed);
        Assert.Contains("usage: sessions kill", Join(await d.DispatchAsync("sessions kill")), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Sessions_And_Kv_MissingBindings()
    {
        var d = new CommandDispatcher(new ShellContext());
        Assert.Contains("list_kv_sessions not available", Join(await d.DispatchAsync("sessions")), StringComparison.Ordinal);
        Assert.Contains("SESSION_REGISTRY", Join(await d.DispatchAsync("kv list")), StringComparison.Ordinal);
        Assert.Contains("storage not available", Join(await d.DispatchAsync("storage list")), StringComparison.Ordinal);
        Assert.Contains("SESSION_RUNTIME", Join(await d.DispatchAsync("sessions kill x")), StringComparison.Ordinal);
        Assert.Contains("(empty context)", Join(d.Dispatch("env")), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Fetch_Get_And_Usage()
    {
        using var handler = new StubHandler((req, _) =>
        {
            var body = Encoding.UTF8.GetBytes("{\"ok\":true}");
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new ByteArrayContent(body),
            });
        });
        using var http = new HttpClient(handler);
        var d = new CommandDispatcher(client: http);
        Assert.Contains("usage: fetch", Join(await d.DispatchAsync("fetch")), StringComparison.Ordinal);
        var got = Join(await d.DispatchAsync("fetch http://example.test/x"));
        Assert.Contains("HTTP 200", got, StringComparison.Ordinal);
        Assert.Contains("ok", got, StringComparison.Ordinal);
    }

    /// <summary>A client to which every address answers with the same body.</summary>
    private static HttpClient Web(byte[] body) => new(new StubHandler((_, _) =>
        Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent(body) })));

    [Fact]
    public async Task Render_draws_with_the_decoder_of_its_host()
    {
        using var web = Web([1, 2, 3]);
        Func<byte[], int, int, string, (IReadOnlyList<string>, double)> one = (data, cols, rows, mode) =>
            ([$"{data.Length} bytes {cols}x{rows} {mode}"], 0);
        Assert.Equal(
            "3 bytes 40x12 256" + ShellOutput.Prompt,
            Join(await new CommandDispatcher(client: web, renderImage: one)
                .DispatchAsync("render --mode 256 --cols 40 --rows 0012 --fps 5 http://example.test/i.png")));

        var two = new CommandDispatcher(client: web, renderImage: (_, _, _, _) => (["A", "B"], 5000));
        var played = (await two.DispatchAsync("render --loop http://example.test/i.gif")).Animated;
        Assert.NotNull(played);
        Assert.True(played.Loop);
        Assert.Equal(["A", "B"], played.Frames);
        Assert.Equal(1000, played.Fps); // however fast the picture says it is
        Assert.Equal(5, (await two.DispatchAsync("render --fps 5. http://example.test/i.gif")).Animated!.Fps);

        // Two pictures without a speed are one.
        var still = new CommandDispatcher(client: web, renderImage: (_, _, _, _) => (["A", "B"], 0));
        Assert.Equal("A" + ShellOutput.Prompt, Join(await still.DispatchAsync("render http://example.test/i.gif")));
    }

    [Fact]
    public async Task Cast_Errors_And_Render_Usage()
    {
        var d = new CommandDispatcher();
        Assert.Contains("usage: cast", Join(await d.DispatchAsync("cast")), StringComparison.Ordinal);
        Assert.Contains("usage: render", Join(await d.DispatchAsync("render")), StringComparison.Ordinal);
        Assert.Contains("unsupported URL scheme", Join(await d.DispatchAsync("cast ftp://x")), StringComparison.Ordinal);
        Assert.Contains("unknown flag", Join(await d.DispatchAsync("cast --bogus x")), StringComparison.Ordinal);
        Assert.Contains("unknown mode", Join(await d.DispatchAsync("render --mode 99 http://x")), StringComparison.Ordinal);
    }

    [Fact]
    public void FmtTable_Empty()
    {
        Assert.Contains("no results", ShellOutput.FmtTable(Array.Empty<IReadOnlyList<string>>(), null), StringComparison.Ordinal);
        var t = ShellOutput.FmtTable(new[] { new[] { "a", "b" } }, new[] { "A", "B" });
        Assert.Contains("A", t, StringComparison.Ordinal);
        Assert.Contains("a", t, StringComparison.Ordinal);
        Assert.Equal("ab", ShellOutput.PadRight("ab", 1));
    }

    [Fact]
    public async Task Kv_Usage_And_FetchPost()
    {
        var kv = new MemoryKvStore();
        var d = new CommandDispatcher(new ShellContext { Env = new MemoryShellEnv(registry: kv) });
        Assert.Contains("usage: kv get", Join(await d.DispatchAsync("kv get")), StringComparison.Ordinal);
        Assert.Contains("usage: kv set", Join(await d.DispatchAsync("kv set onlykey")), StringComparison.Ordinal);
        Assert.Contains("usage: kv delete", Join(await d.DispatchAsync("kv delete")), StringComparison.Ordinal);
        Assert.Contains("usage: kv list", Join(await d.DispatchAsync("kv")), StringComparison.OrdinalIgnoreCase);
        Assert.Contains("set session:z", Join(await d.DispatchAsync("kv set session:z val")), StringComparison.Ordinal);

        using var handler = new StubHandler(async (req, _) =>
        {
            var body = req.Content is null ? "" : await req.Content.ReadAsStringAsync();
            return new HttpResponseMessage(HttpStatusCode.Created)
            {
                Content = new StringContent("posted:" + body),
            };
        });
        using var http = new HttpClient(handler);
        var d2 = new CommandDispatcher(client: http);
        var post = Join(await d2.DispatchAsync("fetch -X POST http://example.test/p hello"));
        Assert.Contains("HTTP 201", post, StringComparison.Ordinal);
        Assert.Contains("posted:", post, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Render_Flag_Parse_Errors_And_EmptyImage()
    {
        var d = new CommandDispatcher(renderImage: (_, _, _, _) => (Array.Empty<string>(), 10));
        Assert.Contains("invalid --cols", Join(await d.DispatchAsync("render --cols xx http://x")), StringComparison.Ordinal);
        Assert.Contains("invalid --rows", Join(await d.DispatchAsync("render --rows xx http://x")), StringComparison.Ordinal);
        Assert.Contains("invalid --fps", Join(await d.DispatchAsync("render --fps xx http://x")), StringComparison.Ordinal);
        Assert.Contains("unknown flag", Join(await d.DispatchAsync("render --wat http://x")), StringComparison.Ordinal);

        using var web = Web([1]);
        const string line = "render http://example.test/i.png";
        Assert.Contains("no renderer configured", Join(await new CommandDispatcher(client: web).DispatchAsync(line)), StringComparison.Ordinal);
        var empty = new CommandDispatcher(client: web, renderImage: (_, _, _, _) => ([], 10));
        Assert.Contains("empty image", Join(await empty.DispatchAsync(line)), StringComparison.Ordinal);
        var broken = new CommandDispatcher(client: web, renderImage: (_, _, _, _) => throw new InvalidOperationException("boom"));
        Assert.Contains("cannot decode image: boom", Join(await broken.DispatchAsync(line)), StringComparison.Ordinal);
    }

    [Theory]
    [InlineData("not-json\n", "invalid cast header")]
    [InlineData("{\"version\":\"2\"}\n[0,\"o\",\"x\"]\n", "unsupported asciicast version: 2")]
    [InlineData("{\"version\":true}\n[0,\"o\",\"x\"]\n", "unsupported asciicast version: True")]
    [InlineData("{\"version\":2}\n[1000000000000000000000000,\"o\",\"x\"]\n", "cast file is too long")]
    [InlineData("{\"version\":2}\n[null,\"o\",\"x\"]\n", "no output events")]
    public async Task A_recording_that_cannot_be_played_is_an_error_line(string recording, string said)
    {
        using var web = Web(Encoding.UTF8.GetBytes(recording));
        Assert.Contains(said, Join(await new CommandDispatcher(client: web).DispatchAsync("cast http://example.test/x")), StringComparison.Ordinal);
    }

    [Fact]
    public async Task What_an_event_holds_is_read_as_the_reference_reads_it()
    {
        using var web = Web(Encoding.UTF8.GetBytes("{\"version\":2.0}\n[true,\"o\",5]\n[false,\"o\",null]\n"));
        var played = (await new CommandDispatcher(client: web).DispatchAsync("cast --fps 1 http://example.test/x")).Animated!;
        Assert.Equal([ShellOutput.ClearScreen, "5None"], played.Frames);
    }

    [Fact]
    public async Task An_answer_that_is_too_long_or_too_slow_is_given_up()
    {
        using var web = Web(new byte[ShellHttp.MaxDownloadBytes + 1]);
        Assert.Contains(
            "cannot fetch: longer than 32 MiB",
            Join(await new CommandDispatcher(client: web).DispatchAsync("cast http://example.test/x")),
            StringComparison.Ordinal);

        using var silent = new HttpClient(new StubHandler(async (_, ct) =>
        {
            await Task.Delay(Timeout.Infinite, ct);
            throw new InvalidOperationException();
        }));
        var slow = await Assert.ThrowsAsync<ShellRequestException>(() => ShellHttp.RequestAsync(
            silent, "GET", "http://example.test/", null, 1, TimeSpan.FromMilliseconds(20), CancellationToken.None));
        Assert.Equal("timed out", slow.Message);

        // A command whose session ends is no error to tell anybody.
        using var ended = new CancellationTokenSource(20);
        foreach (var command in new[] { "fetch", "render", "cast" })
        {
            await Assert.ThrowsAnyAsync<OperationCanceledException>(() =>
                new CommandDispatcher(client: silent).DispatchAsync(command + " http://example.test/", ended.Token));
        }
    }

    [Fact]
    public async Task A_request_is_sent_as_the_reference_sends_it()
    {
        var asked = new List<string>();
        using var web = new HttpClient(new StubHandler(async (request, _) =>
        {
            var body = request.Content is null ? "" : $" {request.Content.Headers.ContentType} {await request.Content.ReadAsStringAsync()}";
            asked.Add($"{request.Method} {request.RequestUri!.AbsoluteUri} {request.Headers.UserAgent}{body}");
            var answer = new HttpResponseMessage(HttpStatusCode.Found);
            answer.Headers.TryAddWithoutValidation("Location", asked.Count == 1 ? "/a b\u00e9" : "");
            return answer;
        }));

        Assert.Contains("HTTP 302", Join(await new CommandDispatcher(client: web).DispatchAsync("fetch -X HEAD http://example.test/ x")), StringComparison.Ordinal);
        Assert.Equal(
            [
                "HEAD http://example.test/ provide-uterm/1.0 application/x-www-form-urlencoded x",
                "HEAD http://example.test/a%20b%E9 provide-uterm/1.0",
            ],
            asked);
        Assert.Contains("invalid URL", Join(await new CommandDispatcher(client: web).DispatchAsync("fetch http://")), StringComparison.Ordinal);
    }

    [Fact]
    public async Task What_a_command_throws_is_an_error_line()
    {
        var broken = new ShellContext { Env = new BrokenEnv() };
        Assert.Contains("env failed: no attributes", Join(await new CommandDispatcher(broken).DispatchAsync("env")), StringComparison.Ordinal);
    }

    [Fact]
    public void Env_Values_Fallback_And_SessionsEmpty()
    {
        var ctx = new ShellContext
        {
            Values = new Dictionary<string, object?> { ["alpha"] = 1, ["_hidden"] = 2 },
            ListKvSessions = _ => Task.FromResult<IReadOnlyList<IReadOnlyDictionary<string, object?>>>(
                Array.Empty<IReadOnlyDictionary<string, object?>>()),
        };
        var d = new CommandDispatcher(ctx);
        var env = Join(d.Dispatch("env"));
        Assert.Contains("alpha", env, StringComparison.Ordinal);
        Assert.DoesNotContain("_hidden", env, StringComparison.Ordinal);
        Assert.Contains("no sessions found", Join(d.Dispatch("sessions")), StringComparison.Ordinal);
    }

    [Fact]
    public void StrUtil_And_Output_Edge()
    {
        Assert.Equal("a  ", ShellOutput.PadRight("a", 3));
        Assert.Contains("—", ShellOutput.Banner, StringComparison.Ordinal);
        Assert.Contains("❯", ShellOutput.Prompt, StringComparison.Ordinal);

        // InternalsVisibleTo — hit residual StrUtil / LineBuffer arms.
        Assert.Null(StrUtil.PySplit1("   \t  "));
        Assert.Equal("x", StrUtil.PyStrip("\f\vx\v\f"));
        Assert.False(StrUtil.Truthy(null));
        Assert.False(StrUtil.Truthy(false));
        Assert.False(StrUtil.Truthy(""));
        Assert.True(StrUtil.Truthy("z"));
        Assert.False(StrUtil.Truthy(0));
        Assert.True(StrUtil.Truthy(1));
        Assert.False(StrUtil.Truthy(0L));
        Assert.False(StrUtil.Truthy(0.0));
        Assert.False(StrUtil.Truthy(0f));
        Assert.True(StrUtil.Truthy(new object()));

        var lb = new LineBuffer();
        lb.Feed("\x1b[1;2A"); // CSI with params (loop arm)
        Assert.Empty(lb.TakeCompleted());
        lb.Feed("ab");
        Assert.Equal("ab", lb.Text);
        lb.Feed("\x04"); // Ctrl-D with buffer: submit line (Go parity)
        Assert.Equal(new[] { "ab" }, lb.TakeCompleted());
        lb.Feed("z\r");
        Assert.Equal(new[] { "z" }, lb.TakeCompleted());
    }

    [Fact]
    public async Task Branch_Coverage_Exceptions_And_Http()
    {
        // Sessions / kill / kv / storage exception paths
        var badLister = new ShellContext
        {
            ListKvSessions = _ => throw new InvalidOperationException("list boom"),
        };
        Assert.Contains("list boom", Join(await new CommandDispatcher(badLister).DispatchAsync("sessions")), StringComparison.Ordinal);

        var boomDo = new BoomDoNamespace();
        var killCtx = new ShellContext { Env = new MemoryShellEnv(runtime: boomDo) };
        Assert.Contains("kill boom", Join(await new CommandDispatcher(killCtx).DispatchAsync("sessions kill x")), StringComparison.Ordinal);

        var boomKv = new BoomKvStore();
        var kvCtx = new ShellContext { Env = new MemoryShellEnv(registry: boomKv) };
        Assert.Contains("kv boom", Join(await new CommandDispatcher(kvCtx).DispatchAsync("kv list")), StringComparison.Ordinal);
        Assert.Contains("usage: kv set", Join(await new CommandDispatcher(kvCtx).DispatchAsync("kv set")), StringComparison.Ordinal);

        var boomStorage = new BoomShellStorage();
        var stCtx = new ShellContext { Storage = boomStorage };
        Assert.Contains("st boom", Join(await new CommandDispatcher(stCtx).DispatchAsync("storage list")), StringComparison.Ordinal);
        Assert.Contains("usage: storage get", Join(await new CommandDispatcher(stCtx).DispatchAsync("storage get")), StringComparison.Ordinal);
        Assert.Contains("no storage keys", Join(await new CommandDispatcher(
            new ShellContext { Storage = new MemoryShellStorage() }).DispatchAsync("storage list")), StringComparison.Ordinal);

        // Idle session + truthy defaults
        var idleSessions = new List<IReadOnlyDictionary<string, object?>>
        {
            new Dictionary<string, object?>
            {
                ["session_id"] = "idle1",
                ["lifecycle_state"] = "paused",
                ["connector_type"] = "pty",
                ["connected"] = false,
            },
        };
        var idleCtx = new ShellContext
        {
            ListKvSessions = _ => Task.FromResult<IReadOnlyList<IReadOnlyDictionary<string, object?>>>(idleSessions),
        };
        Assert.Contains("idle", Join(await new CommandDispatcher(idleCtx).DispatchAsync("sessions")), StringComparison.Ordinal);

        // Fetch usage edges + status colors + error + truncation
        Assert.Contains("usage: fetch", Join(await new CommandDispatcher().DispatchAsync("fetch -X")), StringComparison.Ordinal);
        Assert.Contains("usage: fetch", Join(await new CommandDispatcher().DispatchAsync("fetch -X POST")), StringComparison.Ordinal);

        using var colorHandler = new StubHandler((req, _) =>
        {
            var code = req.RequestUri!.AbsolutePath.Contains("500", StringComparison.Ordinal)
                ? HttpStatusCode.InternalServerError
                : HttpStatusCode.NotFound;
            return Task.FromResult(new HttpResponseMessage(code)
            {
                Content = new StringContent(new string('x', 900)),
            });
        });
        using var colorHttp = new HttpClient(colorHandler);
        var dColor = new CommandDispatcher(client: colorHttp);
        Assert.Contains("HTTP 404", Join(await dColor.DispatchAsync("fetch http://example.test/404")), StringComparison.Ordinal);
        Assert.Contains("HTTP 500", Join(await dColor.DispatchAsync("fetch http://example.test/500")), StringComparison.Ordinal);
        Assert.Contains("…", Join(await dColor.DispatchAsync("fetch http://example.test/404")), StringComparison.Ordinal);

        using var throwHandler = new StubHandler((_, _) => throw new HttpRequestException("net down"));
        using var throwHttp = new HttpClient(throwHandler);
        Assert.Contains("net down", Join(await new CommandDispatcher(client: throwHttp).DispatchAsync("fetch http://example.test/x")), StringComparison.Ordinal);

        Assert.Contains("usage: render", Join(await new CommandDispatcher().DispatchAsync("render --loop --fps 3")), StringComparison.Ordinal);

        using var failHttp = new StubHandler((_, _) => throw new HttpRequestException("gone"));
        using var failClient = new HttpClient(failHttp);
        Assert.Contains("cannot fetch", Join(await new CommandDispatcher(client: failClient).DispatchAsync("render http://example.test/x")), StringComparison.Ordinal);

        // Ctrl-D dispatch + help detail for cast
        var d = new CommandDispatcher();
        Assert.Contains("Goodbye", Join(d.Dispatch("\x04")), StringComparison.Ordinal);
        Assert.Contains("asciicast", Join(d.Dispatch("help cast")), StringComparison.Ordinal);
    }

    private sealed class StubHandler : HttpMessageHandler
    {
        private readonly Func<HttpRequestMessage, CancellationToken, Task<HttpResponseMessage>> _fn;

        public StubHandler(Func<HttpRequestMessage, CancellationToken, Task<HttpResponseMessage>> fn) => _fn = fn;

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            _fn(request, cancellationToken);
    }

    private sealed class BrokenEnv : IShellEnv
    {
        public IKvStore? Registry() => null;
        public IDoNamespace? Runtime() => null;
        public IReadOnlyDictionary<string, string> Attrs() => throw new InvalidOperationException("no attributes");
    }

    private sealed class BoomDoNamespace : IDoNamespace
    {
        public Task KillAsync(string sessionId, CancellationToken ct = default) =>
            throw new InvalidOperationException("kill boom");
    }

    private sealed class BoomKvStore : IKvStore
    {
        public Task<IReadOnlyList<string>> ListAsync(string prefix, CancellationToken ct = default) =>
            throw new InvalidOperationException("kv boom");

        public Task<string?> GetAsync(string key, CancellationToken ct = default) =>
            throw new InvalidOperationException("kv boom");

        public Task PutAsync(string key, string value, CancellationToken ct = default) =>
            throw new InvalidOperationException("kv boom");

        public Task DeleteAsync(string key, CancellationToken ct = default) =>
            throw new InvalidOperationException("kv boom");
    }

    private sealed class BoomShellStorage : IShellStorage
    {
        public Task<IReadOnlyList<string>> ListAsync(CancellationToken ct = default) =>
            throw new InvalidOperationException("st boom");

        public Task<string?> GetAsync(string key, CancellationToken ct = default) =>
            throw new InvalidOperationException("st boom");
    }
}
