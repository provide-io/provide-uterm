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

    /// <summary>The pictures themselves: this port has no decoder of images, but takes one from its host.</summary>
    private static readonly string[] Decoded =
        ["a picture", "a picture with a speed", "an animation", "an animation with a speed and a loop"];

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
    [InlineData("render", 5)]
    public async Task A_line_answers_as_the_reference_does(string section, int count)
    {
        await using var web = await Pages.StartAsync();
        var wrong = new List<string>();
        foreach (var row in SecurityCorpus.Rows(Corpus, section, count))
        {
            var name = SecurityCorpus.Text(row, "name")!;
            if (section == "render" && Decoded.Contains(name)) continue;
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

    /// <summary>
    /// What was recorded while the reference still had <c>py</c>, without it: the command
    /// evaluated code, and is gone from all of them.
    /// </summary>
    private static string WithoutPy(string recorded) =>
        string.Concat(recorded.Split("\r\n").Where(line => !line.Contains("py <expr>", StringComparison.Ordinal)).Select((line, at) => (at > 0 ? "\r\n" : "") + line));

    [Fact]
    public async Task Nothing_evaluates_code()
    {
        async Task<string> Said(string line) => string.Concat((await new CommandDispatcher().DispatchAsync(line)).Text);
        Assert.Equal(ShellOutput.ErrorMsg("no help for 'py'") + ShellOutput.Prompt, await Said("help py"));
        Assert.DoesNotContain("py <expr>", await Said("help"), StringComparison.Ordinal);
        foreach (var line in new[] { "py", "py 1+1", "PY print(1)" })
        {
            Assert.Equal((await Said("sideways")).Replace("sideways", "py", StringComparison.Ordinal), await Said(line));
        }
    }

    [Fact]
    public async Task The_help_and_the_plain_lines_are_those_of_the_reference()
    {
        var dispatcher = new CommandDispatcher();
        async Task<string> Said(string line) => string.Concat((await dispatcher.DispatchAsync(line)).Text);

        Assert.Equal(WithoutPy(SecurityCorpus.Golden(Lines, "help").GetString()!) + ShellOutput.Prompt, await Said("help"));
        foreach (var help in SecurityCorpus.Golden(Lines, "command_help").EnumerateObject().Where(one => one.Name != "py"))
        {
            Assert.Equal(help.Value.GetString() + ShellOutput.Prompt, await Said("help " + help.Name));
        }

        foreach (var row in SecurityCorpus.Rows(Lines, "lines", 18))
        {
            Assert.Equal(
                WithoutPy(string.Concat(row.GetProperty("output").EnumerateArray().Select(one => one.GetString()))),
                await Said(SecurityCorpus.Text(row, "line")!));
        }
    }
}
