//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Shell;

namespace Provide.Uterm.Tests.Shell;

/// <summary>What the reference's shell answers to typed lines, those that ask the web above all.</summary>
public class ShellCommandCorpusTests
{
    private const string Corpus = "shellcommands_golden.json";
    private const string Lines = "dispatcher_golden.json";

    /// <summary>A server that answers with the pages of one row and notes what it is asked.</summary>
    private sealed class Pages : IAsyncDisposable
    {
        private readonly WebApplication _app;
        private JsonElement _pages;

        private Pages()
        {
            var builder = WebApplication.CreateSlimBuilder();
            builder.Logging.ClearProviders();
            builder.WebHost.UseUrls("http://127.0.0.1:0");
            _app = builder.Build();
            _app.Run(AnswerAsync);
        }

        public string Base => _app.Urls.Single();
        public List<(string Method, string Path, string Body)> Asked { get; } = [];

        public static async Task<Pages> StartAsync()
        {
            var pages = new Pages();
            await pages._app.StartAsync();
            return pages;
        }

        public void Show(JsonElement pages)
        {
            _pages = pages;
            Asked.Clear();
        }

        private async Task AnswerAsync(HttpContext context)
        {
            using var reader = new StreamReader(context.Request.Body);
            var path = context.Request.Path.Value!;
            Asked.Add((context.Request.Method, path, await reader.ReadToEndAsync()));
            if (!_pages.TryGetProperty(path, out var page))
            {
                context.Response.StatusCode = StatusCodes.Status404NotFound;
                await context.Response.WriteAsync("nothing here");
                return;
            }

            context.Response.StatusCode = page.GetProperty("status").GetInt32();
            if (page.GetProperty("location").GetString() is { } location)
            {
                context.Response.Headers.Location = location.Replace("{base}", Base, StringComparison.Ordinal);
            }

            await context.Response.Body.WriteAsync(page.GetProperty("body_base64").GetBytesFromBase64());
        }

        public ValueTask DisposeAsync() => _app.DisposeAsync();
    }

    [Theory]
    [InlineData("urls", 27)]
    [InlineData("fetch", 28)]
    [InlineData("flags", 45)]
    [InlineData("cast", 25)]
    [InlineData("render", 26)]
    [InlineData("unknown", 2)]
    public async Task A_line_answers_as_the_reference_does(string section, int count)
    {
        await using var web = await Pages.StartAsync();
        var wrong = new List<string>();
        foreach (var row in SecurityCorpus.Rows(Corpus, section, count))
        {
            var name = SecurityCorpus.Text(row, "name")!;
            web.Show(row.GetProperty("pages"));
            var line = SecurityCorpus.Text(row, "line")!.Replace("{base}", web.Base, StringComparison.Ordinal);

            var result = await new CommandDispatcher().DispatchAsync(line);

            var asked = row.GetProperty("asked").EnumerateArray().Select(one =>
                (SecurityCorpus.Text(one, "method")!, SecurityCorpus.Text(one, "path")!, SecurityCorpus.Text(one, "body")!));
            if (!asked.SequenceEqual(web.Asked)) wrong.Add($"{name}: asked {string.Join(", ", web.Asked)}");
            var output = SecurityCorpus.Text(row, "output");
            var said = result.Animated is null ? string.Concat(result.Text) : null;
            if (output != said) wrong.Add($"{name}: said {said}");
            var animation = row.GetProperty("animation");
            if (animation.ValueKind == JsonValueKind.Null) continue;
            Assert.NotNull(result.Animated);
            if (!animation.GetProperty("frames").EnumerateArray().Select(one => one.GetString()!).SequenceEqual(result.Animated.Frames)
                || animation.GetProperty("fps").GetDouble() != result.Animated.Fps
                || animation.GetProperty("loop").GetBoolean() != result.Animated.Loop)
            {
                wrong.Add($"{name}: played {string.Join('|', result.Animated.Frames)}");
            }
        }

        Assert.Empty(wrong);
    }

    [Fact]
    public void The_limits_are_those_of_the_reference()
    {
        var limits = SecurityCorpus.Golden(Corpus, "limits");
        Assert.Equal(ShellHttp.MaxDownloadBytes, limits.GetProperty("download_bytes").GetInt32());
        Assert.Equal(ShellHttp.MaxRedirects, limits.GetProperty("redirects").GetInt32());
        Assert.Equal(limits.GetProperty("fetch_timeout_s").GetDouble(), ShellHttp.FetchTimeout.TotalSeconds);
        Assert.Equal(limits.GetProperty("media_timeout_s").GetDouble(), ShellHttp.MediaTimeout.TotalSeconds);
        Assert.Equal(WebCommands.MaxFps, limits.GetProperty("fps").GetDouble());
        Assert.Equal(WebCommands.MaxCols, limits.GetProperty("cols").GetInt32());
        Assert.Equal(WebCommands.MaxRows, limits.GetProperty("rows").GetInt32());
        Assert.Equal(WebCommands.MaxRecordingFrames, limits.GetProperty("recording_frames").GetInt32());
    }

    [Fact]
    public async Task The_help_and_the_plain_lines_are_those_of_the_reference()
    {
        var dispatcher = new CommandDispatcher();
        async Task<string> Said(string line) => string.Concat((await dispatcher.DispatchAsync(line)).Text);

        static string ForThisPort(string text) =>
            text.Replace("Supports PNG, JPEG, GIF, APNG, WebP, BMP, TIFF, and more.",
                    "Supports PNG, JPEG, GIF, APNG and WebP.", StringComparison.Ordinal)
                .Replace("  Requires: pip install 'provide-uterm[emulator]'\r\n", "", StringComparison.Ordinal);

        Assert.Equal(SecurityCorpus.Golden(Lines, "help").GetString()! + ShellOutput.Prompt, await Said("help"));
        foreach (var help in SecurityCorpus.Golden(Lines, "command_help").EnumerateObject())
        {
            Assert.Equal(ForThisPort(help.Value.GetString()!) + ShellOutput.Prompt, await Said("help " + help.Name));
        }

        foreach (var row in SecurityCorpus.Rows(Lines, "lines", 20))
        {
            Assert.Equal(
                ForThisPort(string.Concat(row.GetProperty("output").EnumerateArray().Select(one => one.GetString()))),
                await Said(SecurityCorpus.Text(row, "line")!));
        }
    }

    /// <summary>A shell is recorded, so an entry is shown without what its tunnel is opened with.</summary>
    [Fact]
    public async Task An_entry_of_the_registry_is_shown_without_its_secrets()
    {
        foreach (var row in SecurityCorpus.Rows(Lines, "registry", 36))
        {
            var registry = new MemoryKvStore();
            await registry.PutAsync("session:s1", SecurityCorpus.Text(row, "stored")!);
            var dispatcher = new CommandDispatcher(new ShellContext { Env = new MemoryShellEnv(registry) });

            var said = await dispatcher.DispatchAsync(SecurityCorpus.Text(row, "line")!);

            var name = SecurityCorpus.Text(row, "name")!;
            Assert.Equal((name, Output(row)), (name, string.Concat(said.Text)));
        }
    }

    private static string Output(JsonElement row) => string.Concat(row.GetProperty("output").EnumerateArray().Select(one => one.GetString()));

    /// <summary>What a shell says when it is to end a session, and which session it had ended.</summary>
    [Fact]
    public async Task Whether_there_was_a_session_to_end_is_said()
    {
        foreach (var row in SecurityCorpus.Rows(Lines, "kills", 8))
        {
            var (asked, ended) = (new List<string>(), row.GetProperty("ended"));
            var dispatcher = new CommandDispatcher(new ShellContext
            {
                EndSession = (id, _) =>
                {
                    asked.Add(id);
                    return ended.ValueKind == JsonValueKind.String
                        ? Task.FromException<bool>(new InvalidOperationException(ended.GetString()))
                        : Task.FromResult(ended.GetBoolean());
                },
            });

            var said = await dispatcher.DispatchAsync(SecurityCorpus.Text(row, "line")!);

            var name = SecurityCorpus.Text(row, "name")!;
            Assert.Equal((name, Output(row)), (name, string.Concat(said.Text)));
            Assert.Equal(row.GetProperty("asked").EnumerateArray().Select(one => one.GetString()), asked);
        }
    }

    [Theory]
    [InlineData(200, "ended ")]
    [InlineData(201, "usage: ")]
    public async Task An_id_is_no_longer_than_that_of_a_session(int length, string says)
    {
        var dispatcher = new CommandDispatcher(new ShellContext { EndSession = (_, _) => Task.FromResult(true) });
        var said = await dispatcher.DispatchAsync("sessions kill " + string.Concat(Enumerable.Repeat("\U0001D49C", length)));
        Assert.Contains(says, string.Concat(said.Text), StringComparison.Ordinal);
    }

    /// <summary>What others wrote does not steer the terminal that it is listed in.</summary>
    [Fact]
    public async Task The_sessions_are_listed_as_the_reference_lists_them()
    {
        foreach (var row in SecurityCorpus.Rows(Lines, "listings", 6))
        {
            var registry = new MemoryKvStore();
            if (row.TryGetProperty("keys", out var keys))
            {
                foreach (var key in keys.EnumerateArray()) await registry.PutAsync(key.GetString()!, "{}");
            }

            var sessions = !row.TryGetProperty("sessions", out var listed) ? [] : listed.EnumerateArray()
                .Select(one => (IReadOnlyDictionary<string, object?>)one.EnumerateObject().ToDictionary(
                    field => field.Name,
                    field => field.Value.ValueKind == JsonValueKind.String ? field.Value.GetString() : (object?)field.Value.GetBoolean()))
                .ToList();
            var dispatcher = new CommandDispatcher(new ShellContext
            {
                Env = new MemoryShellEnv(registry),
                ListKvSessions = _ => Task.FromResult<IReadOnlyList<IReadOnlyDictionary<string, object?>>>(sessions),
            });

            var said = await dispatcher.DispatchAsync(SecurityCorpus.Text(row, "line")!);

            var name = SecurityCorpus.Text(row, "name")!;
            Assert.Equal((name, Output(row)), (name, string.Concat(said.Text)));
        }
    }

    [Fact]
    public async Task What_is_stored_does_not_steer_the_terminal_either()
    {
        var storage = new MemoryShellStorage();
        storage.Put("a\u001b[2J", "b\u001b[2J");
        var dispatcher = new CommandDispatcher(new ShellContext { Storage = storage });
        Assert.Contains("a\ufffd[2J", string.Concat((await dispatcher.DispatchAsync("storage list")).Text), StringComparison.Ordinal);
        Assert.Contains("\r\nb\ufffd[2J\r\n", string.Concat((await dispatcher.DispatchAsync("storage get a\u001b[2J")).Text), StringComparison.Ordinal);
    }

    /// <summary>What <c>entry_as_shown</c> of the reference makes of the same text.</summary>
    [Theory]
    [InlineData("{\"a\": 1, \"b\": [1.0, -0, 1e22, 123456789012345678901234567890, null, false, {}], \"a\": true}", "{\"a\":true,\"b\":[1.0,0,1e+22,123456789012345678901234567890,null,false,{}]}")]
    [InlineData("{\"a\": \"\\\"\\\\\\/\\b\\f\\n\\r\\t\\u007f\\u0000\"}", "{\"a\":\"\\\"\\\\/\\b\\f\\n\\r\\t\u007f\\u0000\"}")]
    [InlineData("{\"\\udc00\\ud83d\\ude00\\ud83d\": \"x\\udbff\"}", "{\"\\udc00\U0001f600\\ud83d\":\"x\\udbff\"}")]
    [InlineData("{\"share\\u005ftoken\": \"one\", \"share_token\": \"two\"}", "{}")]
    [InlineData("{\"share_token\": \"two\"} x", "{\"share_token\": \"two\"} x")]
    [InlineData("", "")]
    public void An_entry_is_written_as_the_reference_writes_it(string stored, string shown) => Assert.Equal(shown, SessionEntry.AsShown(stored));
}
