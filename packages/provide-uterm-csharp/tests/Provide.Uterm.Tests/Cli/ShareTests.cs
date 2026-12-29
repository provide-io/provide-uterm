//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Cli;
using Provide.Uterm.Pty;
using Provide.Uterm.TunnelClient;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Cli;

/// <summary><c>uterm share</c>, with real programs on real terminals and a server of its own.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliShareTests : IDisposable
{
    private static readonly TimeSpan Prompt = TimeSpan.FromSeconds(3);

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-share-").FullName;

    public void Dispose()
    {
        ShareCommand.OwnTerminal = () => LocalUnixTerminal.IsTerminal(0) ? new LocalUnixTerminal() : null;
        Directory.Delete(_directory, recursive: true);
    }

    private static RunningCommand Share(TunnelDesk desk, params string[] more) => new(["share", "--server", desk.Url, "--token", "t", .. more]);

    private static string Shown(TunnelDesk.Far far) => far.Said(TunnelProtocol.ChannelData);

    // --- what the reference does ---

    [Fact]
    public void The_token_is_the_one_that_is_given_or_in_a_file()
    {
        foreach (var row in Rows("share_golden.json", "tokens", 7))
        {
            var named = row.GetProperty("token_file").GetString();
            var path = named is null ? null : Path.Combine(_directory, named);
            foreach (var file in row.GetProperty("file_contents").EnumerateObject()) File.WriteAllText(Path.Combine(_directory, file.Name), file.Value.GetString());
            if (named?.EndsWith("a directory", StringComparison.Ordinal) == true) Directory.CreateDirectory(path!);
            // Without either, the user's own file would be read.
            if (path is null) continue;
            Assert.Equal((Text(row, "name"), row.GetProperty("resolved").GetString()), (Text(row, "name"), TunnelRegistration.Token(row.GetProperty("token").GetString(), path)));
        }
    }

    [Fact]
    public void A_terminal_is_named_after_its_user_and_machine()
    {
        foreach (var row in Rows("share_golden.json", "display_names", 5).Where(row => row.GetProperty("display_name").ValueKind == JsonValueKind.Null))
        {
            var user = Text(row, "user") == "raises" ? null : Text(row, "user");
            Assert.Equal(Text(row, "resolved"), TunnelRegistration.UserAtHost(name => name == "USER" ? user : "", Text(row, "node")!));
        }
    }

    [Fact]
    public void The_tunnel_is_where_the_server_says()
    {
        foreach (var row in Rows("share_golden.json", "commands", 11))
        {
            var ran = row.GetProperty("ran").TryGetProperty("ws_endpoint", out var at) ? at.GetString() : "";
            Assert.Equal((Text(row, "name"), ran), (Text(row, "name"), TunnelAnswer.Of(Text(row, "server")!, row.GetProperty("tunnel_info")).Endpoint));
        }
    }

    /// <summary>A terminal that says what somebody has written down.</summary>
    private sealed class Scripted(IEnumerable<string?> says, bool isOver) : ISharedTerminal
    {
        private readonly Queue<string?> _says = new(says);

        internal StringBuilder Typed { get; } = new();

        public async Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct)
        {
            if (_says.TryDequeue(out var next)) return next is null ? throw new IOException("the program is gone") : Encoding.UTF8.GetBytes(next, buffer.Span);
            if (!isOver) await Task.Delay(Timeout.InfiniteTimeSpan, ct);
            return 0;
        }

        public Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken ct)
        {
            lock (Typed) Typed.Append(Encoding.UTF8.GetString(data.Span));
            return Task.CompletedTask;
        }

        public void HangUp()
        {
        }

        public ValueTask DisposeAsync() => ValueTask.CompletedTask;
    }

    [Fact]
    public async Task What_is_said_and_typed_goes_through_as_in_the_reference()
    {
        foreach (var row in Rows("share_golden.json", "bridges", 12))
        {
            await using var desk = await TunnelDesk.OpenAsync();
            await using var tunnel = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1", "worker-token");
            await tunnel.ConnectAsync();
            var far = await desk.Opened;
            var reads = row.GetProperty("reads").EnumerateArray().Select(one => one.GetString()).ToList();
            var isLost = row.GetProperty("lost").GetBoolean();
            var log = row.GetProperty("log").EnumerateArray().Select(one => (What: one[0].GetString(), Of: one[one.GetArrayLength() - 1])).ToList();
            var typed = string.Concat(log.Where(one => one.What is "write" or "write_local").Select(one => one.Of.GetString()));
            var sent = string.Concat(log.Where(one => one.What == "send").Select(one => one.Of.GetString()![4..]));
            var receives = row.GetProperty("receives").EnumerateArray().Select(one => one.GetString()).ToList();
            foreach (var one in receives.Where(one => one is { Length: > 0 })) await far.SendAsync(Convert.FromHexString(one!));

            await using var terminal = new Scripted(isLost ? reads : reads.Take(1).Where(one => one is { Length: > 0 }), isOver: false);
            var running = ShareBridge.RunAsync(tunnel, terminal, Task.Delay(Timeout.Infinite));
            await far.UntilAsync(_ => { lock (terminal.Typed) return terminal.Typed.Length >= typed.Length; }, Text(row, "name")!);
            await far.UntilAsync(one => Convert.ToHexString([.. one.Frames.SelectMany(frame => frame.Payload)]).Length >= sent.Length, Text(row, "name")!);
            Assert.Equal((Text(row, "name"), typed), (Text(row, "name"), terminal.Typed.ToString()));
            Assert.Equal(sent, Convert.ToHexString([.. far.Frames.SelectMany(frame => frame.Payload)]), ignoreCase: true);
            if (receives.LastOrDefault() == "") await far.CloseAsync();
            else far.Cut();
            Assert.True(await running.WaitAsync(RunningCommand.Soon));

            if (isLost) continue;
            // The same, and the program is what ends it.
            await using var another = await TunnelDesk.OpenAsync();
            await using var second = new Uterm.TunnelClient.Client(another.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1");
            await second.ConnectAsync();
            await using var ending = new Scripted(reads, isOver: true);
            Assert.False(await ShareBridge.RunAsync(second, ending, Task.Delay(Timeout.Infinite)).WaitAsync(RunningCommand.Soon));
            await (await another.Opened).UntilAsync(one => one.Frames is [.., { IsEof: true }]);
        }
    }

    [Fact]
    public async Task An_empty_message_ends_sharing_while_the_socket_is_still_open()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        await using var tunnel = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1");
        await tunnel.ConnectAsync();
        var far = await desk.Opened;
        await using var terminal = new Scripted([], isOver: false);
        var running = ShareBridge.RunAsync(tunnel, terminal, Task.Delay(Timeout.Infinite));
        await far.SendAsync([]);
        Assert.True(await running.WaitAsync(RunningCommand.Soon));
        Assert.Empty(terminal.Typed.ToString());
    }

    // --- the command ---

    [Fact]
    public async Task A_program_is_shared_until_it_ends()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        desk.Tunnel["expires_at"] = 0;
        desk.Tunnel["share_url"] = "https://uterm.example/\u001b[2Js";
        var got = Path.Combine(_directory, "got");
        await using var command = Share(desk, "--display-name", "mine", "--", "sh", "-c", "stty size; read line; echo \"<$line>\"; echo trouble >&2; exit 3");
        var far = await desk.Opened;
        await far.UntilAsync(one => Shown(one).Contains("24 80\r\n", StringComparison.Ordinal));
        await far.SendAsync(TunnelProtocol.ChannelControl, "{}");
        await far.SendAsync(TunnelProtocol.ChannelData, "h\u00e9\n");
        var (status, said, errors) = await command.EndAsync();
        Assert.Equal((0, ""), (status, errors));
        Assert.Equal(
            "Sharing terminal session...\n  View:    https://uterm.example/[2Js\n  Control: https://uterm.example/c/t-1\n"
            + $"{TunnelAnswer.Of("", JsonSerializer.SerializeToElement(desk.Tunnel)).HowLong(TimeZoneInfo.Local)}\n\nConnected. Press Ctrl+C to stop sharing.\n",
            said);
        Assert.Contains("  Whoever opens a link may stay until 19", said, StringComparison.Ordinal);
        await far.UntilAsync(one => one.Frames is [.., { IsEof: true }]);
        Assert.EndsWith("<h\u00e9>\r\ntrouble\r\n", Shown(far), StringComparison.Ordinal);

        var (body, token, agent) = Assert.Single(desk.Asked);
        Assert.Equal(("""{"tunnel_type":"terminal","display_name":"mine"}""", "Bearer t", "uterm-share/1.0"), (body.GetRawText(), token, agent));
        Assert.Equal(("/tunnel/t-1", "Bearer worker-token"), Assert.Single(desk.Sockets));
    }

    [Fact]
    public async Task Without_a_command_it_is_the_users_shell_and_without_a_name_the_users()
    {
        if (OperatingSystem.IsWindows()) return;
        var shell = Path.Combine(_directory, "shell");
        File.WriteAllText(shell, "#!/bin/sh\necho \"my own shell, $#\"\n");
        File.SetUnixFileMode(shell, UnixFileMode.UserRead | UnixFileMode.UserExecute);
        var before = Environment.GetEnvironmentVariable("SHELL");
        Environment.SetEnvironmentVariable("SHELL", shell);
        try
        {
            await using var desk = await TunnelDesk.OpenAsync();
            await using var command = Share(desk);
            Assert.Equal(0, (await command.EndAsync()).Status);
            await (await desk.Opened).UntilAsync(one => Shown(one) == "my own shell, 0\r\n");
            Assert.EndsWith("@" + Environment.MachineName, Assert.Single(desk.Asked).Body.GetProperty("display_name").GetString(), StringComparison.Ordinal);
        }
        finally
        {
            Environment.SetEnvironmentVariable("SHELL", before);
        }
    }

    /// <summary>The server may take nothing any more, and the program may not want to end.</summary>
    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Ctrl_c_ends_it_whatever_the_program_and_the_server_do(bool reads)
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        desk.Reads = reads;
        var pid = Path.Combine(_directory, "pid");
        await using var command = Share(desk, "--", "sh", "-c", $"trap '' HUP INT TERM; echo $$ > {pid}; while :; do echo {new string('x', 1000)}; done");
        _ = await desk.Opened;
        while (!File.Exists(pid) || new FileInfo(pid).Length == 0) await Task.Delay(5);
        await Task.Delay(300); // Time for what is not read to pile up.
        Assert.False(command.IsOver);
        var clock = Stopwatch.StartNew();
        command.Stop();
        Assert.Equal(0, (await command.EndAsync()).Status);
        Assert.InRange(clock.Elapsed, TimeSpan.Zero, Prompt + TimeSpan.FromSeconds(1));
        await AssertGoneAsync(int.Parse(await File.ReadAllTextAsync(pid)));
    }

    [Fact]
    public async Task Losing_a_tunnel_while_output_is_blocked_stops_the_writer()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        desk.Reads = false;
        var pid = Path.Combine(_directory, "pid");
        await using var command = Share(desk, "--", "sh", "-c", $"echo $$ > '{pid}'; while :; do echo {new string('x', 1000)}; done");
        var far = await desk.Opened;
        using var limit = new CancellationTokenSource(RunningCommand.Soon);
        while (!File.Exists(pid) || new FileInfo(pid).Length == 0) await Task.Delay(5, limit.Token);
        await Task.Delay(300, limit.Token);
        Assert.False(command.IsOver);
        var clock = Stopwatch.StartNew();
        far.Cut();
        Assert.Equal(1, (await command.EndAsync()).Status);
        Assert.InRange(clock.Elapsed, TimeSpan.Zero, TimeSpan.FromSeconds(2));
        await AssertGoneAsync(int.Parse(await File.ReadAllTextAsync(pid, limit.Token)));
    }

    private static async Task AssertGoneAsync(int pid)
    {
        for (var i = 0; i < 200; i++)
        {
            try
            {
                using var process = Process.GetProcessById(pid);
                if (process.HasExited) return;
            }
            catch (ArgumentException)
            {
                return;
            }

            await Task.Delay(20);
        }

        Assert.Fail($"the program is still there");
    }

    [Theory]
    [InlineData(true, " the token\u001b[2J is no good ", ": the token[2J is no good")]
    [InlineData(true, "", "")]
    [InlineData(false, "", "")]
    public async Task A_lost_tunnel_ends_it_and_the_program(bool saysGoodbye, string why, string says)
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        var pid = Path.Combine(_directory, "pid");
        await using var command = Share(desk, "--", "sh", "-c", $"echo $$; exec sleep 60");
        var far = await desk.Opened;
        await far.UntilAsync(one => Shown(one).EndsWith('\n'));
        var clock = Stopwatch.StartNew();
        if (saysGoodbye) await far.CloseAsync(why);
        else far.Cut();
        var (status, _, errors) = await command.EndAsync();
        Assert.Equal((1, $"error: the server has ended the tunnel{says}\n"), (status, errors));
        Assert.InRange(clock.Elapsed, TimeSpan.Zero, Prompt);
        await AssertGoneAsync(int.Parse(Shown(far)));
    }

    [Fact]
    public async Task What_a_program_does_not_take_in_does_not_hide_that_the_tunnel_has_ended()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = Share(desk, "--", "sh", "-c", "stty raw -echo; echo ready; exec sleep 60");
        var far = await desk.Opened;
        await far.UntilAsync(one => Shown(one).Contains("ready", StringComparison.Ordinal));
        for (var i = 0; i < 100; i++) await far.SendAsync(TunnelProtocol.ChannelData, new string('x', 4096));
        await Task.Delay(500); // All of it is there: what is cut off on its way ends with a ping only.
        far.Cut();
        Assert.Equal(1, (await command.EndAsync(TimeSpan.FromSeconds(10))).Status);
    }

    [Fact]
    public async Task What_somebody_types_at_a_program_that_has_ended_ends_nothing()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        await using var tunnel = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1");
        await tunnel.ConnectAsync();
        var far = await desk.Opened;
        await using var terminal = new Deaf();
        var running = ShareBridge.RunAsync(tunnel, terminal, Task.Delay(Timeout.Infinite));
        for (var i = 0; i < 3; i++) await far.SendAsync(TunnelProtocol.ChannelData, "x");
        await terminal.Asked.Task.WaitAsync(RunningCommand.Soon);
        Assert.False(running.IsCompleted);
        far.Cut();
        Assert.True(await running.WaitAsync(RunningCommand.Soon));
    }

    [Fact]
    public async Task Closing_the_client_releases_a_full_input_queue()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        await using var tunnel = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1");
        await tunnel.ConnectAsync();
        var far = await desk.Opened;
        await using var terminal = new Deaf(block: true);
        var running = ShareBridge.RunAsync(tunnel, terminal, Task.Delay(Timeout.Infinite));
        for (var i = 0; i < 1030; i++) await far.SendAsync(TunnelProtocol.ChannelData, "x");
        await terminal.Asked.Task.WaitAsync(RunningCommand.Soon);
        await Task.Delay(300);
        Assert.False(running.IsCompleted);
        await tunnel.CloseAsync();
        Assert.True(await running.WaitAsync(RunningCommand.Soon));
    }

    private sealed class Deaf(bool block = false) : ISharedTerminal
    {
        private int _typed;

        internal TaskCompletionSource Asked { get; } = new();

        public async Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct)
        {
            await Task.Delay(Timeout.Infinite, ct);
            return 0;
        }

        public Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken ct)
        {
            if (block)
            {
                Asked.TrySetResult();
                return Task.Delay(Timeout.Infinite, ct);
            }

            if (++_typed == 3) Asked.SetResult();
            throw new IOException("nobody takes it");
        }

        public void HangUp()
        {
        }

        public ValueTask DisposeAsync() => ValueTask.CompletedTask;
    }

    // --- what goes wrong ---

    [Fact]
    public async Task It_says_what_is_wrong()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var desk = await TunnelDesk.OpenAsync();
        async Task FailsAsync(string why, params string[] more)
        {
            await using var command = Share(desk, more);
            var (status, _, errors) = await command.EndAsync();
            Assert.Equal((1, $"error: {why}\n"), (status, errors));
        }

        await FailsAsync("standard input is no terminal", "--attach");
        await FailsAsync("cannot start no-such-program: No such file or directory", "no-such-program");
        await FailsAsync($"cannot start {_directory}: Permission denied", _directory);
        await FailsAsync("cannot reach server: --server must be an http:// or https:// URL", "--server", "uterm.example");
        await FailsAsync("the token is none: it has characters that cannot be sent", "--token", "a\nb");
        desk.SocketRefusal = (403, "");
        await FailsAsync("the server does not open the tunnel: HTTP 403");
        desk.SocketRefusal = (403, """{"detail":"this tunnel\u001b[2J has expired"}""");
        await FailsAsync("the server does not open the tunnel: this tunnel[2J has expired");
        desk.Withheld = 1;
        await FailsAsync("the server does not open the tunnel: HTTP 403");
        desk.SocketRefusal = null;
        desk.Tunnel["ws_endpoint"] = "ws://user:hunter2@127.0.0.1:1/x"; // pragma: allowlist secret
        await FailsAsync("the server does not open the tunnel");
        desk.Tunnel["ws_endpoint"] = "elsewhere";
        await FailsAsync("the server does not open the tunnel");
        desk.Tunnel["ws_endpoint"] = 5;
        await FailsAsync("invalid tunnel response");
        desk.Refusal = (200, "[]");
        await FailsAsync("invalid tunnel response");
        desk.Refusal = (200, "<html>");
        await FailsAsync("the server's answer to a new tunnel is no JSON");
        desk.Refusal = (403, "not\u001b for you");
        await FailsAsync("tunnel creation failed (HTTP 403): not for you");
        desk.Refusal = (302, "");
        await FailsAsync("tunnel creation failed (HTTP 302): ");
        var (code, _, said) = RunningCommand.Until("error", "share", "--server", "http://127.0.0.1:1", "--token", "t");
        Assert.Equal(1, code);
        Assert.StartsWith("error: cannot reach server: ", said, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Stopped_before_there_is_a_tunnel_it_shares_nothing()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var listener = new Silent();
        await using var command = new RunningCommand("share", "--server", listener.Url, "--token", "t");
        await listener.Accepted;
        command.Stop();
        Assert.Equal((0, "", ""), await command.EndAsync(Prompt));
    }

    /// <summary>A server that takes connections, and never answers.</summary>
    private sealed class Silent : IAsyncDisposable
    {
        private readonly System.Net.Sockets.TcpListener _listener = new(System.Net.IPAddress.Loopback, 0);

        internal Silent()
        {
            _listener.Start();
            Url = $"http://{_listener.LocalEndpoint}";
            Accepted = _listener.AcceptTcpClientAsync();
        }

        internal string Url { get; }

        internal Task<System.Net.Sockets.TcpClient> Accepted { get; }

        public async ValueTask DisposeAsync()
        {
            (await Accepted).Dispose();
            _listener.Dispose();
        }
    }

    // --- the own terminal ---

    /// <summary>A terminal, and somebody in front of it.</summary>
    [Fact]
    public async Task A_terminal_is_shared_and_shows_what_others_type()
    {
        if (OperatingSystem.IsWindows()) return;
        using var own = OwnTerminal.Open();
        ShareCommand.OwnTerminal = () => own.Terminal();
        await using var desk = await TunnelDesk.OpenAsync();
        await using var command = Share(desk, "--attach");
        var far = await desk.Opened;
        await own.UntilTakenAsync();
        await own.TypeAsync("ls\r");
        await far.UntilAsync(one => Shown(one) == "ls\r");
        await far.SendAsync(TunnelProtocol.ChannelData, "from afar");
        await own.UntilShownAsync("from afar");
        await own.TypeAsync("x\u0003y");
        Assert.Equal((0, ""), await StatusOf(command));
        await far.UntilAsync(one => Shown(one).StartsWith("ls\rx", StringComparison.Ordinal) && one.Frames is [.., { IsEof: true }]);
        Assert.Equal("ls\rx", Shown(far));
        Assert.True(own.IsAsBefore());
    }

    [Fact]
    public async Task Sharing_a_terminal_ends_with_ctrl_c_and_with_the_tunnel()
    {
        if (OperatingSystem.IsWindows()) return;
        foreach (var isStopped in new[] { true, false })
        {
            using var own = OwnTerminal.Open();
            ShareCommand.OwnTerminal = () => own.Terminal();
            await using var desk = await TunnelDesk.OpenAsync();
            await using var command = Share(desk, "--attach");
            var far = await desk.Opened;
            await own.UntilTakenAsync();
            if (isStopped) command.Stop();
            else far.Cut();
            Assert.Equal(isStopped ? (0, "") : (1, "error: the server has ended the tunnel\n"), await StatusOf(command));
            Assert.True(own.IsAsBefore());
        }
    }

    private static async Task<(int, string)> StatusOf(RunningCommand command)
    {
        var (status, _, errors) = await command.EndAsync(TimeSpan.FromSeconds(10));
        return (status, errors);
    }

    [Fact]
    public async Task Attached_terminal_stops_at_interrupt_and_releases_a_pending_read()
    {
        using var terminal = new MemoryTerminal();
        terminal.Start();
        await using var attached = new AttachedTerminal(terminal);
        var buffer = new byte[8];
        await attached.WriteAsync("hello"u8.ToArray(), CancellationToken.None);
        await terminal.UntilAsync("hello");
        terminal.Type("abc\u0003def");
        Assert.Equal(3, await attached.ReadAsync(buffer, CancellationToken.None));
        Assert.Equal("abc", Encoding.UTF8.GetString(buffer, 0, 3));
        Assert.Equal(0, await attached.ReadAsync(buffer, CancellationToken.None));

        using var waiting = new MemoryTerminal();
        await using var blocked = new AttachedTerminal(waiting);
        var pending = blocked.ReadAsync(buffer, CancellationToken.None);
        blocked.HangUp();
        Assert.Equal(0, await pending.WaitAsync(RunningCommand.Soon));
    }
}
