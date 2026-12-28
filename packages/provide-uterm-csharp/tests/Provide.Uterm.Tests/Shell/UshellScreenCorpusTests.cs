//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Shell;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Shell;

/// <summary>What a shell keeps for whoever comes late, and how what moves in it ends.</summary>
public sealed class UshellScreenCorpusTests
{
    private const string Screens = "ushellscreen_golden.json";
    private const string Moving = "ushellanimation_golden.json";
    private static readonly TimeSpan Soon = TimeSpan.FromSeconds(30);

    [Fact]
    public async Task Welcome_preserves_the_requested_input_mode()
    {
        foreach (var row in Rows(Screens, "modes", 4))
        {
            var shell = new UshellConnector("s1", new() { InputMode = Text(row, "configured")! });
            await shell.OpenAsync(default);
            if (row.GetProperty("set_before").GetString() is { } mode) shell.SetMode(mode);
            Assert.Equal(Text(row, "welcome"), shell.Poll()[0]["input_mode"]);
            await shell.EndAsync();
        }
    }

    [Fact]
    public void Invalid_modes_are_refused()
    {
        Assert.Throws<ArgumentException>(() => new UshellConnector("s1", new() { InputMode = "unknown" }));
        Assert.Throws<ArgumentException>(() => new UshellConnector("s1").SetMode("unknown"));
    }

    [Fact]
    public void The_limits_are_those_of_the_reference()
    {
        Assert.Equal(KeptScreen.MaxLines, Golden(Screens, "lines").GetInt32());
        Assert.Equal(KeptScreen.MaxCharacters, Golden(Screens, "chars").GetInt32());
        Assert.Equal(ShellOutput.ClearScreen, Golden(Screens, "clear").GetString());
    }

    [Fact]
    public void Output_is_kept_as_far_as_it_can_still_be_seen()
    {
        foreach (var row in Rows(Screens, "kept", 35))
        {
            var (name, kept) = (Text(row, "name"), new KeptScreen());
            if (row.TryGetProperty("made", out var made))
            {
                foreach (var part in made.EnumerateArray()) kept.Add(string.Concat(Enumerable.Repeat(part[0].GetString(), part[1].GetInt32())));
                Assert.Equal((name, row.GetProperty("length").GetInt32()), (name, kept.Text.EnumerateRunes().Count()));
                Assert.Equal((name, Text(row, "sha256")), (name, Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(kept.Text)))));
                continue;
            }

            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                kept.Add(step[0].GetString()!);
                Assert.Equal((name, step[1].GetString()), (name, kept.Text));
            }
        }
    }

    [Fact]
    public async Task Who_comes_late_sees_what_the_others_do()
    {
        foreach (var row in Rows(Screens, "sessions", 7))
        {
            var (name, shell) = (Text(row, "name"), new UshellConnector("s1"));
            await shell.OpenAsync(default);
            var before = Golden(Screens, "before");
            var empty = shell.GetSnapshot();
            Assert.Equal((Text(before, "screen"), JsonSerializer.Serialize(before.GetProperty("cursor"))), (empty["screen"], JsonSerializer.Serialize(empty["cursor"])));
            shell.Poll();
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                if (step.TryGetProperty("type", out var typed)) await shell.AnswerInputAsync(typed.GetString()!, default);
                else shell.ClearScreen();
                Assert.Equal((name, Text(step, "screen")), (name, shell.GetSnapshot()["screen"]));
            }
        }
    }

    [Fact]
    public async Task The_cursor_stands_behind_what_is_typed()
    {
        var shell = new UshellConnector("s1");
        await shell.OpenAsync(default);
        shell.Poll();
        await shell.AnswerInputAsync("a\U0001f600b", default);
        Assert.Equal(new Dictionary<string, object?> { ["x"] = ShellOutput.Prompt.Length + 3, ["y"] = 1 }, shell.GetSnapshot()["cursor"]);
        // It is taken back as it was typed, by characters.
        Assert.Equal("\b \b\b \b", Shown(await shell.AnswerInputAsync("\u007f\u007f", default)).Single());
        Assert.Contains("current_line: 'a'", shell.GetAnalysis(), StringComparison.Ordinal);
    }

    private sealed class Web : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage { Content = new StringContent(Text(Golden(Moving, "pages"), request.RequestUri!.AbsoluteUri)!) });
    }

    private static IEnumerable<string> Shown(IEnumerable<Dictionary<string, object?>> frames) =>
        frames.Where(one => (string)one["type"]! == "term").Select(one => (string)one["data"]!);

    [Fact]
    public async Task An_animation_goes_and_ends_as_recorded()
    {
        var frame = TimeSpan.FromSeconds(1.0 / Golden(Moving, "fps").GetInt32());
        foreach (var row in Rows(Moving, "rows", 11))
        {
            using var web = new HttpClient(new Web());
            var (name, shell) = (Text(row, "name"), new UshellConnector("s1", new UshellConnectorConfig { HttpClient = web }));
            await shell.OpenAsync(default);
            shell.Poll();
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                if (step.TryGetProperty("type", out var typed))
                {
                    Assert.Equal((name, Text(step, "wrote")), (name, string.Concat(Shown(await shell.AnswerInputAsync(typed.GetString()!, default)))));
                }
                else if (step.TryGetProperty("hold", out _))
                {
                    shell.HandleControl("flow_pause");
                    await Task.Delay(2 * frame);
                }
                else if (step.TryGetProperty("release", out _))
                {
                    shell.HandleControl("flow_resume");
                }
                else
                {
                    var expected = step.GetProperty("saw").EnumerateArray().Select(one => one.GetString()!).ToList();
                    var saw = new List<string>();
                    while (saw.Count < expected.Count)
                    {
                        await shell.WaitForOutputAsync(default).WaitAsync(Soon);
                        saw.AddRange(Shown(shell.Poll()));
                    }

                    if (step.TryGetProperty("watch", out _)) saw = saw[..expected.Count];
                    else
                    {
                        await Task.Delay(4 * frame);
                        saw.AddRange(Shown(shell.Poll()));
                    }

                    Assert.Equal((name, string.Join('|', expected)), (name, string.Join('|', saw)));
                }
            }

            await shell.EndAsync();
        }
    }

    [Fact]
    public async Task An_animation_stands_still_until_somebody_looks()
    {
        using var web = new HttpClient(new Web());
        var filled = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var shell = new UshellConnector("s1", new UshellConnectorConfig
        {
            HttpClient = web,
            RenderImage = (_, _, _, _) => (new QueueOfFrames(filled), 10_000),
        });
        await shell.OpenAsync(default);
        try
        {
            shell.Poll();
            await shell.AnswerInputAsync("render --loop http://web.example/ab\r", default);
            await filled.Task.WaitAsync(Soon);
            Assert.Equal(UshellConnector.MaxPending, shell.Poll().Count);
            await shell.WaitForOutputAsync(default).WaitAsync(Soon);
        }
        finally
        {
            await shell.EndAsync();
        }

        // One that ended with its session leaves nothing behind.
        Assert.Empty(shell.Poll());
        Assert.False(shell.IsConnected());
        await shell.WaitForOutputAsync(default).WaitAsync(Soon);
    }

    // The producer advances only after it queues each frame. Signal at the end of
    // the first pass, independent of the timer resolution on the test runner.
    private sealed class QueueOfFrames(TaskCompletionSource filled) : IReadOnlyList<string>
    {
        public int Count => UshellConnector.MaxPending;
        public string this[int index] => index % 2 == 0 ? "F1" : "F2";

        public IEnumerator<string> GetEnumerator()
        {
            for (var i = 0; i < Count; i++) yield return this[i];
            filled.TrySetResult();
        }

        System.Collections.IEnumerator System.Collections.IEnumerable.GetEnumerator() => GetEnumerator();
    }

    /// <summary>A command can outlast its session. What it then has to show would never end.</summary>
    [Fact]
    public async Task No_animation_begins_when_the_session_is_over()
    {
        var asked = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var go = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var web = new HttpClient(new Late(asked, go.Task));
        var shell = new UshellConnector("s1", new UshellConnectorConfig { HttpClient = web });
        await shell.OpenAsync(default);
        shell.Poll();
        var answered = shell.AnswerInputAsync("cast --loop http://web.example/ab\rhelp clear\r", default);
        await asked.Task.WaitAsync(Soon);
        await shell.EndAsync();
        go.SetResult();
        Assert.Equal("cast --loop http://web.example/ab\r\nhelp clear\r\n", Shown(await answered.WaitAsync(Soon)).Single());
    }

    private sealed class Late(TaskCompletionSource asked, Task go) : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            asked.SetResult();
            await go;
            return new HttpResponseMessage { Content = new StringContent(Text(Golden(Moving, "pages"), request.RequestUri!.AbsoluteUri)!) };
        }
    }
}
