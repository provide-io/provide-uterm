//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Emulator;
using Provide.Uterm.Cli;
using Provide.Uterm.Worker;

namespace Provide.Uterm.Tests;

public sealed class WorkerEmulatorTests
{
    private static JsonElement Corpus()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "worker_emulator.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing worker emulator corpus");
        using var data = JsonDocument.Parse(File.ReadAllText(Path.Combine(directory.FullName, "spec", "worker_emulator.json")));
        return data.RootElement.Clone();
    }

    public static IEnumerable<object[]> Cases()
    {
        foreach (var group in Corpus().EnumerateObject())
        {
            var index = 0;
            foreach (var row in group.Value.EnumerateArray())
            {
                yield return [group.Name, row.TryGetProperty("name", out var name) ? name.GetString()! : $"q{index}", index];
                index++;
            }
        }
    }

    private static TerminalEmulator Create() => new(80, 24, encoding: ReceiveEncoding.Utf8, workerMode: true);

    [Fact]
    public void Keyboard_stack_is_local_to_the_worker()
    {
        var terminal = Create();
        Assert.Equal("\x1b[=1u\x1b[=3u", terminal.ProcessWorker("\x1b[>1u\x1b[=2;2u"));
        Assert.Equal("\x1b[=2u", terminal.ProcessWorker("\x1b[=1;3u"));
        Assert.Equal("\x1b[=4u", terminal.ProcessWorker("\x1b[>4u"));
        Assert.Equal("\x1b[=2u", terminal.ProcessWorker("\x1b[<u"));
        Assert.Equal("\x1b[=0u", terminal.ProcessWorker("\x1b[<u"));
        Assert.DoesNotContain("\x1b[>", terminal.AnsiScreen());
        Assert.DoesNotContain("\x1b[<", terminal.AnsiScreen());
        Assert.Equal("\x1b[>4;2m", terminal.ProcessWorker("\x1b[>4;2m"));
        Assert.DoesNotContain("\x1b[4m", terminal.AnsiScreen());
    }

    [Fact]
    public void Dropped_control_bytes_and_requests_never_reach_viewers()
    {
        foreach (var row in Corpus().GetProperty("queries").EnumerateArray())
        {
            var terminal = Create();
            foreach (var ch in row.GetProperty("input").GetString()!)
                Assert.Empty(terminal.ProcessWorker(ch.ToString()));
        }
        var worker = Create();
        Assert.Equal("A", worker.ProcessWorker("A\x1b_"));
        Assert.Empty(worker.ProcessWorker(new string('x', 100_000)));
        Assert.Equal("B", worker.ProcessWorker("\x1b\\B"));
        Assert.Empty(worker.ProcessWorker("\u0090xx\u009c\u009e42\u009c\u009fabc\u009c"));
        Assert.Empty(worker.ProcessWorker("\x1b[" + new string('1', 1000) + "z"));
        Assert.Equal("AB", worker.GetSnapshot().Screen.TrimEnd());
    }

    [Fact]
    public async Task Interactive_attach_saves_and_restores_keyboard_once()
    {
        using var stream = new MemoryStream("\x1b[=1u\x1b[=2u"u8.ToArray());
        using var display = new MemoryStream();
        await WorkerCommands.AttachStreamsAsync(stream, display, TextWriter.Null,
            token => Task.Delay(Timeout.Infinite, token), saveModes: true);
        var bytes = Encoding.ASCII.GetString(display.ToArray());
        Assert.Contains("\x1b[>0u\x1b[=1u\x1b[=2u", bytes);
        const string saved = "\x1b[?1;7;25;1000;1002;1003;1004;1005;1006;1015;2004";
        Assert.StartsWith(saved + "s", bytes);
        Assert.EndsWith(saved + "r", bytes);
        Assert.Equal(2, bytes.Split("\x1b[>0u").Length);
        Assert.Equal(2, bytes.Split("\x1b[<u").Length);
    }

    [Fact]
    public async Task Detached_worker_replies_from_its_own_screen_even_when_remote_output_is_filtered()
    {
        if (OperatingSystem.IsWindows()) return;
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var token = deadline.Token;
        var root = Environment.GetEnvironmentVariable("TMPDIR") ?? Path.GetTempPath();
        var home = Path.Combine(root, Path.GetRandomFileName());
        Directory.CreateDirectory(home, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        try
        {
            const string script = "stty raw -echo; printf '\\033[2;3H\\033[6n'; "
                + "r=$(dd bs=1 count=6 2>/dev/null); test \"$r\" = \"$(printf '\\033[2;3R')\" && printf GOT; "
                + "dd bs=1 count=1 >/dev/null 2>&1";
            var worker = new PersistentWorker("query", Path.Combine(home, "s"),
                ["/bin/sh", "-c", script], remoteFilter: _ => "");
            var running = worker.RunAsync(token);
            try
            {
                await worker.Ready.WaitAsync(token);
                while (!worker.Snapshot().Screen.Contains("GOT", StringComparison.Ordinal))
                    await Task.Delay(10, token);
                Assert.False(worker.Attached);
                await worker.SendAsync("q", token);
                await running.WaitAsync(token);
            }
            finally { await worker.ShutdownAsync(); }
        }
        finally { Directory.Delete(home, recursive: true); }
    }

    [Fact]
    public void C1_controls_titles_and_charset_designation_survive_fragmentation()
    {
        var terminal = Create();
        Assert.Equal("\x1b]2;Hello\x1b\\", terminal.ProcessWorker("\u009d2;Hello\u009c"));
        Assert.Equal("Hello", terminal.Screen.Title);
        Assert.Equal("\x1b[?1004h", terminal.ProcessWorker("\u009b?1004h"));
        Assert.Empty(terminal.ProcessWorker("\x1b("));
        Assert.Equal("\x1b(0q\x1b(B", terminal.ProcessWorker("0q\x1b(B"));
        Assert.Equal("─", terminal.GetSnapshot().Screen.TrimEnd());
        Assert.Empty(terminal.ProcessWorker("\x1b]0;" + new string('x', 9000) + "\a"));
        Assert.Empty(terminal.ProcessWorker("\x1b]0;ab\x1b]0;?\a"));
        Assert.Equal("Hello", terminal.Screen.Title);
        Assert.Equal("\u001bc", terminal.ProcessWorker("\u001bc"));
        Assert.DoesNotContain("\x1b[?1004h", terminal.AnsiScreen());
    }

    [Fact]
    public void Invalid_keyboard_and_csi_parameters_are_consumed_without_changing_the_screen()
    {
        var terminal = Create();
        foreach (var body in new[] { ">1;2;3u", ">999999999999u", "<1;2u", "=32u", "=1;5u", ">1m", "2\n3H" })
            Assert.Empty(terminal.ProcessWorker("\x1b[" + body));
        for (var i = 0; i < 32; i++)
            Assert.Equal("\x1b[=1u", terminal.ProcessWorker("\x1b[>1u"));
        Assert.Empty(terminal.ProcessWorker("\x1b[>2u"));
        Assert.Equal("\x1b[=0u", terminal.ProcessWorker("\x1b[<32u"));
        Assert.Empty(terminal.GetSnapshot().Screen.TrimEnd());
    }

    [Fact]
    public void Resizing_an_alternate_grid_discards_out_of_bounds_primary_cells()
    {
        var worker = Create();
        worker.ProcessWorker("first\x1b[24;1Hlast\x1b[?1049h");
        worker.Resize(3, 3);
        worker.Resize(80, 24);
        worker.ProcessWorker("\x1b[?1049l");
        Assert.Equal("fir", worker.GetSnapshot().Screen.TrimEnd());
    }

    [Theory]
    [InlineData(47)]
    [InlineData(1047)]
    [InlineData(1049)]
    public void Alternate_screen_repaints_itself_then_restores_the_main_screen(int mode)
    {
        var worker = Create();
        worker.ProcessWorker($"main\x1b[?{mode}h\x1b[Halt\x1b[?{mode}h");
        Assert.Equal("alt", worker.GetSnapshot().Screen.TrimEnd());
        Assert.StartsWith($"\x1b[?{mode}h", worker.AnsiScreen());
        worker.ProcessWorker($"\x1b[?{mode}l");
        Assert.Equal("main", worker.GetSnapshot().Screen.TrimEnd());
        Assert.DoesNotContain($"\x1b[?{mode}h", worker.AnsiScreen());
        if (mode == 1049) Assert.Equal(4, worker.GetSnapshot().Cursor.X);
    }

    [Fact]
    public void Reset_clears_the_stream_and_keyboard_stack()
    {
        var worker = Create();
        worker.ProcessWorker("\x1b[>1u\x1b[>4;2m\x1b[?1049h\x1b_abc");
        worker.Reset();
        worker.ProcessWorker("ready");
        Assert.Equal("ready", worker.GetSnapshot().Screen.TrimEnd());
        Assert.DoesNotContain("\x1b[=1u", worker.AnsiScreen());
        Assert.DoesNotContain("\x1b[>4;2m", worker.AnsiScreen());
    }

    [Theory]
    [MemberData(nameof(Cases))]
    public void Every_boundary(string family, string name, int index)
    {
        var row = Corpus().GetProperty(family)[index];
        var source = Encoding.UTF8.GetBytes(row.GetProperty(family == "modes" ? "set" : "input").GetString()!);
        for (var at = 0; at <= source.Length; at++)
        {
            var terminal = Create();
            var replies = new StringBuilder();
            terminal.Screen.WriteProcessInput = data => replies.Append(data);
            if (family == "queries") terminal.Process("\x1b[2;3H"u8);
            terminal.Process(source.AsSpan(0, at));
            terminal.Process(source.AsSpan(at));
            var snapshot = terminal.GetSnapshot();
            switch (family)
            {
                case "controls":
                    Assert.Equal(row.GetProperty("text").GetString(), snapshot.Screen.TrimEnd());
                    Assert.Equal(row.GetProperty("x").GetInt32(), snapshot.Cursor.X);
                    Assert.Equal(row.GetProperty("y").GetInt32(), snapshot.Cursor.Y);
                    break;
                case "queries":
                    Assert.Equal(row.GetProperty("reply").GetString(), replies.ToString());
                    Assert.Equal((2, 1), (snapshot.Cursor.X, snapshot.Cursor.Y));
                    break;
                case "modes":
                    var expected = name switch
                    {
                        "keyboard" => "\x1b[=1u",
                        "indexed" => "38;5;131m",
                        _ => row.GetProperty("set").GetString()!,
                    };
                    Assert.Contains(expected, terminal.AnsiScreen());
                    terminal.Process(Encoding.UTF8.GetBytes(row.GetProperty("reset").GetString()!));
                    Assert.DoesNotContain(expected, terminal.AnsiScreen());
                    break;
                default:
                    Assert.Fail(family);
                    break;
            }
        }
    }
}
