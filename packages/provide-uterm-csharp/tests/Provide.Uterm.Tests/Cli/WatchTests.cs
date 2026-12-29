//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Cli;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Pty;
using Provide.Uterm.Vt;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Cli;

/// <summary><c>uterm watch</c>: what it keeps, what it draws, and what is asked of a server for it.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliWatchTests : IDisposable
{
    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-watch-").FullName;
    private readonly string? _home = Environment.GetEnvironmentVariable("HOME");

    public void Dispose()
    {
        ShareCommand.OwnTerminal = () => LocalUnixTerminal.IsTerminal(0) ? new LocalUnixTerminal() : null;
        Environment.SetEnvironmentVariable("HOME", _home);
        Directory.Delete(_directory, recursive: true);
    }

    // --- what is asked for ---

    private static WatchCommand.Target TargetOf(params string[] args) => WatchCommand.TargetOf(CommandLine.Read(WatchCommand.Spec, args)!);

    [Fact]
    public async Task Watch_and_control_accept_the_shared_message_limits()
    {
        var url = new UriBuilder { Host = System.Net.IPAddress.Loopback.ToString(), Path = "/s/t" }.Uri.AbsoluteUri;
        Assert.Equal(1 << 20, TargetOf(url, "--token", "test").MaxMessageBytes);
        foreach (var row in Rows("tunnelclient_golden.json", "message_limits", 5))
        {
            int limit = row.GetProperty("bytes").GetInt32();
            string[] args = [url, "--token", "test", "--max-message-bytes", row.GetProperty("bytes").GetRawText()];
            if (row.GetProperty("valid").GetBoolean())
            {
                Assert.Equal(limit, TargetOf(args).MaxMessageBytes);
                await using var worker = new Uterm.Bridge.TermBridge(limit);
                Assert.Equal(limit, worker.MaxMessageBytes);
                await using var client = new Uterm.TunnelClient.Client(url, maxMessageBytes: limit);
                Assert.Equal(limit, client.MaxMessageBytes);
            }
            else
            {
                Assert.Throws<InvalidOperationException>(() => TargetOf(args));
                Assert.Throws<ArgumentOutOfRangeException>(() => new Uterm.Bridge.TermBridge(limit));
                Assert.Throws<ArgumentOutOfRangeException>(() => new Uterm.TunnelClient.Client(url, maxMessageBytes: limit));
            }
        }
    }

    [Fact]
    public void Tunnels_are_found_in_links_as_in_the_reference()
    {
        foreach (var row in Rows("watch_golden.json", "extracted", 24))
            Assert.Equal((Text(row, "name"), Text(row, "id")), (Text(row, "name"), WatchCommand.TunnelOf(Text(row, "value")!)));
    }

    /// <summary>A link may be anybody's: it gets the user's own token only when the user says so.</summary>
    [Fact]
    public void The_token_goes_to_whom_the_reference_sends_it()
    {
        if (OperatingSystem.IsWindows()) return;
        var files = Golden("watch_golden.json", "files");
        var paths = new Dictionary<string, string> { ["{default}"] = Path.Combine(_directory, ".uterm", "session_token"), ["{other}"] = Path.Combine(_directory, "other") };
        Directory.CreateDirectory(Path.Combine(_directory, ".uterm"));
        foreach (var (name, path) in paths) File.WriteAllText(path, Text(files, name.Trim('{', '}')) + "\n");
        Environment.SetEnvironmentVariable("HOME", _directory);
        foreach (var row in Rows("watch_golden.json", "tokens", 31))
        {
            var args = row.GetProperty("argv").EnumerateArray().Select(one => paths.Aggregate(one.GetString()!, (word, path) => word.Replace(path.Key, path.Value, StringComparison.Ordinal))).ToArray();
            var target = TargetOf(args);
            Assert.Equal(
                (Text(row, "name"), Text(row, "host"), Text(row, "token")),
                (Text(row, "name"), new Uri(target.Url).IdnHost.Trim('[', ']').Replace("::ffff:127.0.0.1", "::ffff:7f00:1", StringComparison.Ordinal), target.Token));
        }
    }

    [Theory]
    [InlineData("wss://h/base/ws/browser/t/term", "t", "-s", "HTTPS://h/base//")]
    [InlineData("wss://h:8443/ws/browser/t/term", "https://u:p@h:8443/s/t?token=1")]
    [InlineData("ws://i/ws/browser/t/term", "https://h/s/t", "-s", "http://i")]
    public void It_is_a_tunnel_of_the_server_that_is_named_or_else_of_its_link(string url, params string[] args) =>
        Assert.Equal(url, TargetOf([.. args, "--token", "x"]).Url);

    [Theory]
    [InlineData("--server is required when passing a bare tunnel ID", "a")]
    [InlineData("--server is required when passing a bare tunnel ID", "a", "--server", "")]
    [InlineData("TUNNEL names no tunnel", "a/../b", "-s", "http://x")]
    [InlineData("TUNNEL names no tunnel", "https://x/other")]
    [InlineData("the server must be an http:// or https:// URL", "ftp://x/s/a")]
    [InlineData("this has to be started in a terminal", "a", "-s", "http://x")]
    public void What_cannot_be_watched_is_refused(string why, params string[] args) =>
        Assert.Equal((1, "", $"error: {why}\n"), RunningCommand.Until("error", ["watch", .. args]));

    // --- what is kept ---

    private static Dictionary<string, object?> Request(string id, string method = "GET", object? headers = null) => new()
    {
        ["_channel"] = "http", ["type"] = "http_req", ["id"] = id, ["method"] = method, ["url"] = "/", ["headers"] = headers,
    };

    private static WatchModel Watched(params Dictionary<string, object?>[] frames)
    {
        var model = new WatchModel("t", "horizontal");
        foreach (var frame in frames) model.Take(frame);
        return model;
    }

    private static void Press(WatchModel model, params WatchKey[] keys)
    {
        foreach (var key in keys) model.Press(key);
    }

    private static string? Selected(WatchModel model) => model.Shown().ElementAtOrDefault(model.Cursor)?.Id;

    [Fact]
    public void What_is_said_about_http_is_found_as_in_the_reference()
    {
        foreach (var row in Rows("watch_golden.json", "frames", 18))
        {
            var frames = new HttpFrames();
            var read = row.GetProperty("messages").EnumerateArray().Select(one => frames.Read(one.GetString()!)).ToList();
            Assert.True(JsonElement.DeepEquals(row.GetProperty("read"), JsonSerializer.SerializeToElement(read)), Text(row, "name"));
        }
    }

    [Fact]
    public void An_answer_goes_to_the_latest_request_that_it_names()
    {
        var model = Watched(
            Request("a"),
            Request("b"),
            Request("a", "PUT"),
            new()
            {
                ["type"] = "http_res", ["id"] = "a", ["status"] = 204.7, ["status_text"] = "No Content", ["duration_ms"] = 1.5, ["body_size"] = "x",
                ["body_truncated"] = 1, ["body_binary"] = true, ["headers"] = new Dictionary<string, object?> { ["B"] = "1", ["A"] = 2L, ["C"] = null },
            },
            new() { ["type"] = "http_res", ["id"] = "none", ["status"] = 500 },
            new() { ["type"] = "other" },
            []);
        Assert.Equal(3, model.Requests);
        var shown = model.Shown();
        Assert.Equal((null, null), (shown[0].Answer, shown[1].Answer));
        Assert.Equal(("a", "PUT", "/"), (shown[2].Id, shown[2].Method, shown[2].Url));
        var answer = shown[2].Answer!;
        Assert.Equal((204, "No Content", 1.5, "", 0, false, true), (answer.Status, answer.Text, answer.DurationMs, answer.Content.Body, answer.Content.Size, answer.Content.IsTruncated, answer.Content.IsBinary));
        Assert.Equal([("B", "1"), ("A", "2"), ("C", "")], answer.Content.Headers);
    }

    [Fact]
    public void The_oldest_are_forgotten_and_the_one_looked_at_stays()
    {
        var model = Watched([.. Enumerable.Range(0, WatchModel.MostExchanges).Select(n => Request($"{n}", n == 1 ? "PUT" : "GET"))]);
        Press(model, WatchKey.Filter, WatchKey.Down);
        Assert.Equal("2", Selected(model));
        model.Take(Request("new"));
        Assert.Equal("2", Selected(model));
        // This one is not among those that are shown.
        model.Take(Request("newer"));
        Assert.Equal(("2", 0, WatchModel.MostExchanges + 2), (Selected(model), model.Cursor, model.Requests));
        Press(model, [.. Enumerable.Repeat(WatchKey.Filter, 7)]);
        Assert.Equal(WatchModel.MostExchanges, model.Shown().Count);

        var large = new Dictionary<string, object?> { ["h"] = new string('x', 32 << 20) };
        model = Watched(Request("1"), Request("2", headers: large), Request("3"));
        model.Take(new Dictionary<string, object?> { ["type"] = "http_res", ["id"] = "3", ["headers"] = large });
        Assert.Equal(["3"], model.Shown().Select(one => one.Id));
    }

    // --- the keys ---

    [Fact]
    public void Keys_change_the_layout_and_move_among_the_requests()
    {
        var model = Watched(Request("1"), Request("2", "POST"), Request("3"));
        var layouts = Enumerable.Range(0, 3).Select(_ => { model.Press(WatchKey.Layout); return model.Layout; }).ToList();
        Assert.Equal(["vertical", "modal", "horizontal"], layouts);
        Press(model, WatchKey.Up, WatchKey.Down, WatchKey.Down, WatchKey.Down);
        Assert.Equal("3", Selected(model));
        model.Press(WatchKey.Filter);
        // Where it was there is nothing any more.
        Assert.Equal(("GET", "1"), (model.Filter, Selected(model)));
        model.Press(WatchKey.Down);
        Assert.Equal("3", Selected(model));
        var filters = Enumerable.Range(0, 7).Select(_ => { model.Press(WatchKey.Filter); return model.Filter; }).ToList();
        Assert.Equal(["POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", ""], filters);

        var empty = Watched();
        Press(empty, WatchKey.Down, WatchKey.Up, WatchKey.Enter, WatchKey.Filter);
        Assert.Equal((0, null, null, null), (empty.Cursor, Selected(empty), empty.Details(), empty.Alone()));
        Assert.False(empty.IsOver);
        empty.Press(WatchKey.Quit);
        Assert.True(empty.IsOver);
    }

    [Fact]
    public void The_details_are_on_their_own_in_the_modal_layout_only()
    {
        var model = Watched(Request("1"), Request("2"));
        model.Press(WatchKey.Enter);
        Assert.Null(model.Alone());
        Press(model, WatchKey.Layout, WatchKey.Layout, WatchKey.Enter);
        var lines = model.Alone()!;
        Assert.Equal("GET /", lines[0]);
        // Not made again for every key, but for an answer.
        Assert.Same(lines, model.Alone());
        Press(model, [WatchKey.Up, .. Enumerable.Repeat(WatchKey.Down, 50)]);
        Assert.Equal((lines.Count - 1, 0), (model.Scroll, model.Cursor));
        model.Press(WatchKey.Up);
        Assert.Equal(lines.Count - 2, model.Scroll);
        model.Take(new Dictionary<string, object?> { ["type"] = "http_res", ["id"] = "1", ["status"] = 200, ["status_text"] = "OK" });
        Assert.Equal("200 OK \u2014 0ms", model.Alone()![1]);
        Press(model, WatchKey.Escape, WatchKey.Down, WatchKey.Enter);
        Assert.Equal(("2", 0, lines.Count), (Selected(model), model.Scroll, model.Alone()!.Count));
    }

    [Fact]
    public void A_sequence_of_a_terminal_is_one_key_or_none()
    {
        Assert.Equal(
            [WatchKey.Down, WatchKey.Up, WatchKey.Down, WatchKey.Enter, WatchKey.Escape],
            WatchCommand.KeysOf("j\u001b[A\u001bOB\rx\u001b[1;5q\u001b[200~\u001b"));
        Assert.Equal([WatchKey.Quit, WatchKey.Quit, WatchKey.Layout, WatchKey.Filter], WatchCommand.KeysOf("q\u0003lf\u001bOl"));
    }

    // --- what is drawn ---

    private static readonly Dictionary<string, object?>[] Traffic =
    [
        new() { ["type"] = "http_req", ["id"] = "1", ["method"] = "GET", ["url"] = "/api/health", ["headers"] = new Dictionary<string, object?> { ["Host"] = "x" } },
        new() { ["type"] = "http_req", ["id"] = "2", ["method"] = "POST", ["url"] = "/api/data" },
        new()
        {
            ["type"] = "http_res", ["id"] = "1", ["status"] = 200, ["status_text"] = "OK", ["duration_ms"] = 12, ["body_size"] = 2048,
            ["headers"] = new Dictionary<string, object?> { ["Content-Type"] = "text/plain" },
        },
    ];

    private static WatchModel Viewed(string layout, params Dictionary<string, object?>[] frames)
    {
        var model = new WatchModel("tunXYZ", layout) { IsConnected = true };
        foreach (var frame in frames) model.Take(frame);
        return model;
    }

    [Fact]
    public void The_view_shows_the_requests_the_one_looked_at_in_full_and_how_it_stands()
    {
        var model = Viewed("horizontal", Traffic);
        model.Columns = 100;
        Assert.Equal(
            [
                "uterm watch \u2014 tunXYZ",
                "  Method  URL                                      Status Dur      Size",
                "> GET     /api/health                              200    12ms     2.0KB",
                "  POST    /api/data                                ...    -        -",
                "",
                "GET /api/health",
                "200 OK \u2014 12ms",
                "",
                "Request Headers",
                "  Host: x",
                "",
                "Response Headers",
                "  Content-Type: text/plain",
                " tunXYZ  Connected  2 requests  layout=horizontal  filter=ALL  [l]ayout [f]ilter [q]uit",
            ],
            WatchView.Render(model));

        model = new WatchModel("t", "horizontal") { Columns = 200 };
        model.Press(WatchKey.Filter);
        const string Status = "0 requests  layout=horizontal  filter=GET  [l]ayout [f]ilter [q]uit";
        Assert.Equal(["  (no requests)", "", "(select a request)", $" t  Disconnected  {Status}"], WatchView.Render(model)[2..]);
        model.Trouble = "refused\u001b[2J";
        Assert.Equal($" t  Disconnected (refused\ufffd[2J)  {Status}", WatchView.Render(model)[^1]);
    }

    [Fact]
    public void The_vertical_layout_has_the_details_beside_the_requests()
    {
        var model = Viewed("vertical", Traffic);
        (model.Columns, model.Rows) = (120, 10);
        Assert.Equal(
            [
                "uterm watch \u2014 tunXYZ",
                "  Method  URL                       Status Dur      Size     \u2502 GET /api/health",
                "> GET     /api/health               200    12ms     2.0KB    \u2502 200 OK \u2014 12ms",
                "  POST    /api/data                 ...    -        -        \u2502",
                "                                                             \u2502 Request Headers",
                "                                                             \u2502   Host: x",
                "                                                             \u2502",
                "                                                             \u2502 Response Headers",
                "                                                             \u2502   Content-Type: text/plain",
                " tunXYZ  Connected  2 requests  layout=vertical  filter=ALL  [l]ayout [f]ilter [q]uit",
            ],
            WatchView.Render(model));
        model.Rows = 5;
        Assert.Equal(5, WatchView.Render(model).Count);
    }

    [Fact]
    public void The_modal_layout_is_of_the_requests_or_of_one_of_them()
    {
        var model = Viewed("modal", Traffic[0], Traffic[1], new(Traffic[2]) { ["body_b64"] = Convert.ToBase64String("line 1\r\n\tline 2"u8) });
        Assert.DoesNotContain("  Host: x", WatchView.Render(model));
        model.Press(WatchKey.Enter);
        var open = WatchView.Render(model);
        Assert.Equal("GET /api/health", open[0]);
        Assert.Equal(["Response Body", "line 1", "    line 2", " [j] down [k] up [esc] back [q]uit"], open[^4..]);
        model.Rows = 3;
        model.Press(WatchKey.Down);
        Assert.Equal(["200 OK \u2014 12ms", "", " [j] down [k] up [esc] back [q]uit"], WatchView.Render(model));
    }

    [Theory]
    [InlineData("horizontal")]
    [InlineData("vertical")]
    [InlineData("modal")]
    public void The_one_looked_at_is_in_sight(string layout)
    {
        var model = Viewed(layout, [.. Enumerable.Range(0, 100).Select(n => new Dictionary<string, object?> { ["type"] = "http_req", ["id"] = $"{n}", ["method"] = "GET", ["url"] = $"/{n}" })]);
        foreach (var rows in new[] { 5, 10, 24, 200 })
        {
            (model.Rows, model.Cursor) = (rows, 0);
            for (var n = 0; n < 70; n++)
            {
                var lines = WatchView.Render(model);
                Assert.Contains(lines, line => line.StartsWith("> ", StringComparison.Ordinal) && line.Contains($" /{n} ", StringComparison.Ordinal));
                Assert.StartsWith(" tunXYZ", lines[^1], StringComparison.Ordinal);
                Assert.True(lines.Count <= rows);
                model.Press(WatchKey.Down);
            }
        }
    }

    [Fact]
    public void What_a_request_says_drives_nothing_and_fits_whatever_happens()
    {
        var random = new Random(1);
        T OneOf<T>(params T[] all) => all[random.Next(all.Length)];
        string[] texts = ["GET", "", "\u001b]0;x\u0007\r\n\u009b2J\u202e", "\u65e5\u672c\u8a9e", "\u2028\ud800", "e\u0301\ttab", "aGk=", new('x', 300)];
        object[] numbers = [0, 200, -3, 1.5, 1e30, 5_000_000];
        for (var run = 0; run < 50; run++)
        {
            var model = Viewed("horizontal");
            (model.Columns, model.Rows) = (random.Next(200), random.Next(60));
            for (var step = 0; step < 30; step++)
            {
                if (random.Next(2) == 0) model.Press(OneOf(WatchKey.Layout, WatchKey.Filter, WatchKey.Up, WatchKey.Down, WatchKey.Enter, WatchKey.Escape));
                else
                {
                    model.Take(new Dictionary<string, object?>
                    {
                        ["type"] = OneOf("http_req", "http_res"), ["id"] = OneOf("a", "b"), ["method"] = OneOf(texts), ["url"] = OneOf(texts), ["status"] = OneOf(numbers),
                        ["status_text"] = OneOf(texts), ["duration_ms"] = OneOf(numbers), ["body_size"] = OneOf(numbers),
                        ["body_b64"] = random.Next(2) == 0 ? OneOf(texts) : Convert.ToBase64String(Encoding.UTF8.GetBytes(OneOf(texts))),
                        ["headers"] = new Dictionary<string, object?> { [OneOf(texts)] = OneOf(texts) },
                    });
                }

                var lines = WatchView.Render(model);
                Assert.True(lines.Count <= model.Rows);
                foreach (var line in lines)
                {
                    Assert.DoesNotMatch(@"[\p{C}\u2028\u2029]", line);
                    Assert.True(line.EnumerateRunes().Sum(one => Math.Max(0, Wcwidth.RuneWidth(one.Value))) <= model.Columns);
                }
            }
        }
    }

    [Theory]
    [InlineData("aGk=", false, false, 0, "hi")]
    [InlineData("/w==", false, false, 0, "\ufffd")]
    [InlineData("!!!notb64", false, false, 0, "(decode error)")]
    [InlineData("aGk", false, false, 0, "(decode error)")]
    [InlineData("aG k=", false, false, 0, "(decode error)")]
    [InlineData("", true, true, 2048, "(truncated, 2.0KB)")]
    [InlineData("", false, true, 3 * 1024 * 1024, "(binary, 3.0MB)")]
    public void A_body_is_text_or_what_is_known_of_it(string body, bool isTruncated, bool isBinary, double size, string shown) =>
        Assert.Equal(["Request Body", shown], WatchView.DetailLines(new("1", "GET", "/", new([], body, size, isTruncated, isBinary)))[^2..]);

    [Theory]
    [InlineData("short", 40, "short")]
    [InlineData("abcdef", 4, "abc\u2026")]
    [InlineData("abcd", 4, "abcd")]
    [InlineData("ab", 1, "\u2026")]
    [InlineData("ab", 0, "")]
    [InlineData("", 0, "")]
    [InlineData("\u65e5\u672c\u8a9e", 6, "\u65e5\u672c\u8a9e")]
    [InlineData("\u65e5\u672c\u8a9e", 5, "\u65e5\u672c\u2026")]
    [InlineData("\u65e5\u672c\u8a9e", 4, "\u65e5\u2026")]
    [InlineData("e\u0301e\u0301", 2, "e\u0301e\u0301")]
    public void Text_that_is_too_long_is_cut(string text, int width, string shown) => Assert.Equal(shown, WatchView.Cut(text, width));

    // --- the command, on a terminal ---

    private const string Entered = "\u001b[?1049h\u001b[?25l\u001b[?7l\u001b[H";
    private const string Left = "\u001b[?7h\u001b[?25h\u001b[?1049l";

    private static string Asked(string id, string url) => ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?>
    {
        ["_channel"] = "http", ["type"] = "http_req", ["id"] = id, ["method"] = "GET", ["url"] = url,
    });

    [Fact]
    public async Task It_shows_what_goes_on_until_whoever_watches_leaves()
    {
        if (OperatingSystem.IsWindows()) return;
        using var own = OwnTerminal.Open(100, 24);
        ShareCommand.OwnTerminal = own.Terminal;
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = new RunningCommand("watch", $"{desk.Url}/app/inspect/t1?x=1", "--token", "secret");
        var far = await desk.Opened;
        Assert.Equal(("/ws/browser/t1/term", "Bearer secret"), Assert.Single(desk.Sockets));
        await own.UntilShownAsync(" t1  Connected  0 requests");
        await far.SendAsync([1, 2]);
        await far.SayAsync($"output{Asked("1", "/a")}{Asked("2", "/b")}");
        await own.UntilShownAsync("Connected  2 requests");
        Assert.Matches(new Regex(@"> GET {5}/a .*\r\n {2}GET {5}/b "), own.Shown);
        await own.TypeAsync("jl");
        await own.UntilShownAsync("layout=vertical");
        await own.UntilShownAsync("> GET     /b ");
        own.Forget();
        own.Resize(12, 2);
        await own.TypeAsync("l");
        await own.UntilShownAsync("\u001b[Huterm watch\u2026\u001b[K\r\n  Method  U\u2026\u001b[K\u001b[J");
        await own.TypeAsync("q");
        Assert.Equal((0, "", ""), await command.EndAsync());
        await own.UntilShownAsync(Left);
        Assert.True(own.IsAsBefore());
    }

    [Theory]
    [InlineData("your sign-in has ended", " t1  Disconnected (your sign-in has ended)  1 requests")]
    [InlineData("", " t1  Disconnected  1 requests")]
    public async Task It_goes_on_showing_what_there_was_when_the_tunnel_ends(string why, string shown)
    {
        if (OperatingSystem.IsWindows()) return;
        using var own = OwnTerminal.Open(120, 24);
        ShareCommand.OwnTerminal = own.Terminal;
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = new RunningCommand("watch", "t1", "--server", desk.Url + "/", "--token", "x");
        var far = await desk.Opened;
        await far.SayAsync(Asked("1", "/a"));
        await far.CloseAsync(why);
        await own.UntilShownAsync(shown);
        Assert.Contains("> GET     /a ", own.Shown, StringComparison.Ordinal);
        Assert.StartsWith(Entered, own.Shown, StringComparison.Ordinal);
        command.Stop();
        Assert.Equal(0, (await command.EndAsync(TimeSpan.FromSeconds(5))).Status);
        await own.UntilShownAsync(Left);
    }

    [Fact]
    public async Task It_says_why_it_cannot_see_a_tunnel_and_never_the_token()
    {
        if (OperatingSystem.IsWindows()) return;
        foreach (var isThere in new[] { true, false })
        {
            using var own = OwnTerminal.Open(120, 24);
            ShareCommand.OwnTerminal = own.Terminal;
            await using var desk = await TunnelDesk.OpenAsync();
            desk.SocketRefusal = (403, """{"detail":"not for you"}""");
            await using var command = new RunningCommand("watch", "t1", "-s", isThere ? desk.Url : $"http://127.0.0.1:{FreePort()}", "--token", "secret");
            await own.UntilShownAsync(isThere ? "Disconnected (not for you)" : "Disconnected (");
            Assert.DoesNotContain("secret", own.Shown, StringComparison.Ordinal);
            await own.TypeAsync("\u0003");
            Assert.Equal(0, (await command.EndAsync()).Status);
        }
    }

    [Fact]
    public async Task Watch_renders_live_and_final_frames_and_restores_the_terminal()
    {
        using var terminal = new MemoryTerminal();
        ShareCommand.OwnTerminal = () => terminal;
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = new RunningCommand("watch", "t1", "--server", desk.Url, "--token", "x");
        var far = await desk.Opened;
        await terminal.UntilAsync(Entered);
        await terminal.UntilAsync("Connected  0 requests");
        await far.SendAsync([1, 2]);
        await far.SayAsync(Asked("1", "/a"));
        await terminal.UntilAsync("> GET     /a ");
        terminal.Type("l");
        await terminal.UntilAsync("layout=vertical");
        await far.CloseAsync("finished");
        await terminal.UntilAsync("Disconnected (finished)  1 requests");
        terminal.Type("q");
        Assert.Equal(0, (await command.EndAsync()).Status);
        await terminal.UntilAsync(Left);
        Assert.False(terminal.Active);
    }

    [Fact]
    public async Task Watch_reports_refusal_and_exits_on_interrupt()
    {
        using var terminal = new MemoryTerminal();
        ShareCommand.OwnTerminal = () => terminal;
        await using var desk = await TunnelDesk.OpenAsync();
        desk.SocketRefusal = (403, """{"detail":"not for you"}""");
        await using var command = new RunningCommand("watch", "t1", "-s", desk.Url, "--token", "x");
        await terminal.UntilAsync("Disconnected (not for you)");
        terminal.Type("\u0003");
        Assert.Equal(0, (await command.EndAsync()).Status);
    }
}
