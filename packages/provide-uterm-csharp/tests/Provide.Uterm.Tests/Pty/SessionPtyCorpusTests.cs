//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Pty;
using Provide.Uterm.Server;
using static Provide.Uterm.Tests.SecurityCorpus;
using FrameList = System.Collections.Generic.IReadOnlyList<System.Collections.Generic.Dictionary<string, object?>>;

namespace Provide.Uterm.Tests.Pty;

public sealed class SessionPtyCorpusTests
{
    private const string Cases = "ptyconnector_golden.json";
    private const string Guards = "ptyguards_golden.json";

    private static Dictionary<string, object?> Config(JsonElement row) =>
        (Dictionary<string, object?>)UtermServer.ConfigValue(row.GetProperty("config"))!;

    private static void Check(string? error, Action action) =>
        Assert.Equal(error, Record.Exception(action)?.Message);

    [Fact]
    public void Guards_match_the_reference()
    {
        foreach (var row in Rows(Guards, "commands", 11))
            Check(Text(row, "error"), () => ProgramConfig.ValidateCommand(Text(row, "value")!));
        foreach (var row in Rows(Guards, "usernames", 13))
            Check(Text(row, "error"), () => ProgramConfig.ValidateUsername(Text(row, "value")!));
        foreach (var row in Rows(Guards, "envs", 10))
        {
            var value = row.GetProperty("value");
            var env = value.TryGetProperty("__generated__", out var count)
                ? Enumerable.Range(0, count.GetInt32()).ToDictionary(n => $"K{n}", _ => "")
                : UtermServer.ConfigValue(value);
            Check(Text(row, "error"), () => new ProgramConfig(new Dictionary<string, object?> { ["command"] = "/bin/sh", ["env"] = env }));
        }
    }

    [Fact]
    public void Configs()
    {
        Assert.Equal(PtyConnector.ReadSize, Golden(Cases, "read_size").GetInt32());
        Assert.Equal(PtyConnector.BufferCap, Golden(Cases, "buffer_cap").GetInt32());
        foreach (var row in Rows(Cases, "configs", 21))
        {
            var config = Config(row);
            if (row.TryGetProperty("message", out var message))
            {
                Assert.Equal(message.GetString(), Assert.Throws<ArgumentException>(() => new ProgramConfig(config)).Message);
                continue;
            }

            var state = row.GetProperty("state");
            var options = new ProgramConfig(config);
            Assert.Equal(state.GetProperty("cols").GetInt32(), options.Cols);
            Assert.Equal(state.GetProperty("rows").GetInt32(), options.Rows);
            Assert.Equal(state.GetProperty("args").Deserialize<string[]>(), options.Arguments);
            Assert.Equal(state.GetProperty("inject").GetBoolean(), options.Inject);
            Assert.Equal(Text(state, "input_mode"), options.Mode);
            Assert.Equal(state.GetProperty("connected").GetBoolean(), new PtyConnector(config).IsConnected());
        }
    }

    private sealed class Child : IPtyProgram
    {
        internal Queue<byte[]?> Output { get; } = new();
        internal List<string> Written { get; } = [];
        internal bool Fails { get; init; }
        internal bool ReadFails { get; init; }
        internal bool Blocked { get; set; }

        internal void Say(JsonElement chunks)
        {
            foreach (var piece in chunks.EnumerateArray())
                Output.Enqueue(piece.GetString() is { Length: > 0 } data ? Encoding.Latin1.GetBytes(data) : null);
        }

        public byte[]? Read() => ReadFails ? throw new IOException() : Output.Count == 0 ? null : Output.Dequeue();
        public int Write(ReadOnlySpan<byte> bytes)
        {
            if (Fails) throw new IOException();
            if (Blocked) return -1;
            Written.Add(Encoding.UTF8.GetString(bytes));
            return bytes.Length;
        }

        public Task EndAsync() => Task.CompletedTask;
    }

    private static void Match(JsonElement expected, FrameList frames)
    {
        foreach (var frame in frames) frame.Remove("ts");
        Assert.True(JsonElement.DeepEquals(expected, JsonSerializer.SerializeToElement(frames)));
    }

    [Fact]
    public async Task Sessions()
    {
        foreach (var row in Rows(Cases, "sessions", 20))
        {
            var child = new Child();
            child.Say(row.GetProperty("chunks"));
            var terminal = new PtyConnector(Config(row), () => child);
            await terminal.OpenAsync(default);
            foreach (var entry in row.GetProperty("log").EnumerateArray())
            {
                var step = entry.GetProperty("step");
                if (entry.TryGetProperty("analysis", out var analysis))
                {
                    Assert.Equal(analysis.GetString(), terminal.GetAnalysis());
                    continue;
                }

                if (entry.TryGetProperty("error", out var error))
                {
                    Assert.Equal(error.GetString(), Assert.Throws<ArgumentException>(() => terminal.SetMode(step[1].GetString()!)).Message);
                    continue;
                }

                FrameList frames = step[0].GetString() switch
                {
                    "poll" => terminal.Poll(),
                    "mode" => terminal.SetMode(step[1].GetString()!),
                    "control" => terminal.HandleControl(step[1].GetString()!),
                    "snapshot" => [terminal.GetSnapshot()],
                    "clear" => terminal.ClearScreen(),
                    _ => throw new InvalidOperationException(step.ToString()),
                };
                Match(entry.GetProperty("messages"), frames);
                Assert.Equal(entry.GetProperty("connected").GetBoolean(), terminal.IsConnected());
                Assert.Equal(entry.GetProperty("buffer_len").GetInt32(), ((string)terminal.GetSnapshot()["screen"]!).EnumerateRunes().Count());
            }

            await terminal.EndAsync();
        }
    }

    private static PtyConnector Terminal(Child child) => new(new Dictionary<string, object?> { ["command"] = "/bin/sh" }, () => child);

    [Fact]
    public async Task Inputs()
    {
        foreach (var row in Rows(Cases, "inputs", 5))
        {
            var child = new Child { Fails = row.GetProperty("writes_fail").GetBoolean() };
            var terminal = Terminal(child);
            await terminal.OpenAsync(default);
            if (row.GetProperty("paused").GetBoolean()) terminal.HandleControl("pause");
            Match(row.GetProperty("messages"), await terminal.AnswerInputAsync(Text(row, "data")!, default));
            Assert.Equal(row.GetProperty("written").Deserialize<string[]>(), child.Written);
            Assert.Equal(row.GetProperty("connected").GetBoolean(), terminal.IsConnected());
            await terminal.EndAsync();
        }
    }

    [Fact]
    public async Task Last_words_after_a_failed_write()
    {
        foreach (var row in Rows(Cases, "failed_writes", 4))
        {
            var child = new Child { Fails = true };
            child.Say(row.GetProperty("left"));
            var terminal = Terminal(child);
            await terminal.OpenAsync(default);
            if (row.GetProperty("flow_paused").GetBoolean()) terminal.HandleControl("flow_pause");
            Match(row.GetProperty("messages"), await terminal.AnswerInputAsync("x", default));
            Assert.Equal(row.GetProperty("connected").GetBoolean(), terminal.IsConnected());
            Match(row.GetProperty("polled_after"), terminal.Poll());
            await terminal.EndAsync();
        }
    }

    [Fact]
    public async Task Pending_input_is_bounded_and_retried_in_order()
    {
        var child = new Child { Blocked = true };
        var terminal = Terminal(child);
        await terminal.OpenAsync(default);
        await terminal.AnswerInputAsync("first", default);
        await terminal.AnswerInputAsync(new string('x', 1 << 20), default);
        await terminal.AnswerInputAsync("second", default);
        Assert.Empty(child.Written);
        child.Blocked = false;
        terminal.Poll();
        Assert.Equal(["first", "second"], child.Written);
        await terminal.EndAsync();
    }

    [Fact]
    public async Task An_unreadable_terminal_has_ended()
    {
        var terminal = new PtyConnector(new Dictionary<string, object?> { ["command"] = "/unused" }, () => new Child { ReadFails = true });
        await terminal.OpenAsync(CancellationToken.None);
        Assert.Empty(terminal.Poll());
        Assert.False(terminal.IsConnected());
        await terminal.EndAsync();
    }

    [Fact]
    public void Program_arguments_and_environment_values_must_be_strings()
    {
        var config = new Dictionary<string, object?> { ["command"] = "/unused", ["args"] = 1 };
        Assert.Throws<ArgumentException>(() => new ProgramConfig(config));
        config.Remove("args");
        config["env"] = new Dictionary<string, int> { ["NUM"] = 1 };
        Assert.Throws<ArgumentException>(() => new ProgramConfig(config));
    }
}
