//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Audit;
using Provide.Uterm.Cli;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Cli;

/// <summary>What <c>uterm</c> answers to a command line, and the commands that need no tunnel.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliCommandsTests : IDisposable
{
    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-cli-").FullName;

    public void Dispose() => Directory.Delete(_directory, recursive: true);

    private static (int Status, string Out, string Err) Run(params string[] args)
    {
        var (o, e) = (new StringWriter(), new StringWriter());
        return (Root.Execute(args, o, e), o.ToString().ReplaceLineEndings("\n"), e.ToString().ReplaceLineEndings("\n"));
    }

    private static readonly string[] Names = ["server", "share", "tunnel", "inspect", "watch", "gateway", "ssh-key", "proxy", "listen", "audit", "doctor", "mcp-config", "open", "worker", "attach"];

    [Fact]
    public void Help_lists_the_commands_and_each_has_its_own()
    {
        var (status, help, errors) = Run("--help");
        Assert.Equal((0, ""), (status, errors));
        Assert.StartsWith("usage: uterm [-h] [--version] COMMAND ...\n", help, StringComparison.Ordinal);
        Assert.Equal(Names, help.Split("commands:\n")[1].Split("\n\n")[0].Split('\n').Select(line => line.Trim().Split(' ')[0]));
        foreach (var name in Names)
        {
            var (code, own, said) = Run(name, "-h");
            Assert.Equal((0, ""), (code, said));
            Assert.StartsWith($"usage: uterm {name} [-h]", own, StringComparison.Ordinal);
        }
    }

    /// <summary>What each command takes is written down once, for all the ports.</summary>
    [Fact]
    public void Every_command_takes_what_it_takes_in_the_reference()
    {
        var besides = Rows("commandline_golden.json", "differences", 4).Where(one => one.GetProperty("ports").EnumerateArray().Any(port => port.GetString() == "csharp")).ToList();
        Assert.All(besides, one => Assert.NotEqual("", Text(one, "why")));
        var ours = new List<(string Command, Command Spec)>();
        void Walk(string path, Command command)
        {
            ours.Add((path, command));
            foreach (var one in command.Actions ?? []) Walk($"{path} {one.Name}".Trim(), one);
        }

        Walk("", Root.Tree);
        var reference = Rows("commandline_golden.json", "commands", 22).ToList();
        Assert.Equal(reference.Select(one => Text(one, "command")), ours.Select(one => one.Command));
        foreach (var (row, (name, spec)) in reference.Zip(ours))
        {
            var added = besides.Where(one => Text(one, "command") == name).Select(one => Text(one, "name")!).ToList();
            Assert.Equal(added.Order(), spec.Arguments.Select(one => one.Name).Where(added.Contains).Order());
            Assert.Equal(
                row.GetProperty("arguments").EnumerateArray().Select(one =>
                    (name, Text(one, "name")!, Text(one, "short"), Text(one, "takes")!, one.GetProperty("required").GetBoolean(), Text(one, "default"), WordsOf(one))),
                spec.Arguments.Where(one => !added.Contains(one.Name)).Select(one =>
                    (name, one.Name, one.Short, TakesOf(one), one.IsRequired || (!one.IsOption && one.Kind != ArgumentKind.Rest), one.Default, one.Choices is null ? null : string.Join('|', one.Choices))));
        }

        static string? WordsOf(JsonElement one) =>
            one.GetProperty("choices") is { ValueKind: JsonValueKind.Array } words ? string.Join('|', words.EnumerateArray().Select(word => word.GetString())) : null;
        static string TakesOf(Argument one) => one.Kind switch { ArgumentKind.Switch => "nothing", ArgumentKind.Rest => "rest", _ => "value" };
    }

    [Theory]
    [InlineData("--version")]
    [InlineData("-V")]
    public void The_version_is_shown(string option)
    {
        var expected = File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "VERSION")).Trim();
        Assert.Equal(expected, Root.Version);
        Assert.Equal((0, $"uterm {expected} (C#)\n", ""), Run(option));
        Assert.Contains($"Provide.Uterm {expected} ", DoctorCommand.CheckServerPackage().Detail, StringComparison.Ordinal);
    }

    [Theory]
    [InlineData("", "uterm", "the following arguments are required: COMMAND")]
    [InlineData("help", "uterm", "argument COMMAND: invalid choice: 'help' (choose from server, share, tunnel, inspect, watch, gateway, ssh-key, proxy, listen, audit, doctor, mcp-config, open, worker, attach)")]
    [InlineData("--url x", "uterm", "unrecognized arguments: --url")]
    [InlineData("proxy", "uterm proxy", "the following arguments are required: HOST, PORT")]
    [InlineData("proxy h x", "uterm proxy", "argument PORT: invalid int value: 'x'")]
    [InlineData("proxy h 0", "uterm proxy", "argument PORT: must be from 1 to 65535, got 0")]
    [InlineData("proxy h 23 --port 65536", "uterm proxy", "argument --port/-p: must be from 0 to 65535, got 65536")]
    [InlineData("proxy h 23 --transport websocket", "uterm proxy", "argument --transport: invalid choice: 'websocket' (choose from telnet, ssh)")]
    [InlineData("proxy h 23 --path x", "uterm proxy", "argument --path: must start with / and have no query, fragment or space")]
    [InlineData("proxy h 23 --path /x?y", "uterm proxy", "argument --path: must start with / and have no query, fragment or space")]
    [InlineData("proxy h 23 --once", "uterm proxy", "unrecognized arguments: --once")]
    [InlineData("proxy h 23 --ssh-user=u", "uterm proxy", "unrecognized arguments: --ssh-user=u")]
    [InlineData("listen", "uterm listen", "the following arguments are required: WS_URL")]
    [InlineData("listen ws://h --host=x", "uterm listen", "unrecognized arguments: --host=x")]
    [InlineData("listen http://h", "uterm listen", "WS_URL must be a ws:// or wss:// URL without a fragment")]
    [InlineData("listen ws://h/#x", "uterm listen", "WS_URL must be a ws:// or wss:// URL without a fragment")]
    [InlineData("listen ws://h --color-mode 8", "uterm listen", "argument --color-mode: invalid choice: '8' (choose from passthrough, 256, 16)")]
    [InlineData("listen ws://h --text-encoding ebcdic", "uterm listen", "argument --text-encoding: must be latin-1, cp437 or utf-8, got 'ebcdic'")]
    [InlineData("share", "uterm share", "the following arguments are required: --server/-s")]
    [InlineData("share -s http://h --command=x", "uterm share", "unrecognized arguments: --command=x")]
    [InlineData("share -s http://h --token -tok", "uterm share", "argument --token: expected one argument (use --token=VALUE for a value starting with '-')")]
    [InlineData("tunnel -s http://h", "uterm tunnel", "the following arguments are required: PORT")]
    [InlineData("tunnel 80 --url=ws://h", "uterm tunnel", "the following arguments are required: --server/-s")]
    [InlineData("inspect 80 -s http://h --upstream=x", "uterm inspect", "unrecognized arguments: --upstream=x")]
    [InlineData("inspect 80 -s http://h --intercept=1", "uterm inspect", "argument --intercept: ignored explicit argument '1'")]
    [InlineData("inspect 80 -s http://h --intercept-timeout 0", "uterm inspect", "argument --intercept-timeout: must be from 1 to 86400, got 0")]
    [InlineData("inspect 80 -s http://h --intercept-timeout-action wait", "uterm inspect", "argument --intercept-timeout-action: invalid choice: 'wait' (choose from forward, drop)")]
    [InlineData("watch", "uterm watch", "the following arguments are required: TUNNEL")]
    [InlineData("watch t --layout round", "uterm watch", "argument --layout: invalid choice: 'round' (choose from horizontal, vertical, modal)")]
    [InlineData("audit", "uterm audit", "the following arguments are required: ACTION")]
    [InlineData("audit list", "uterm audit", "argument ACTION: invalid choice: 'list' (choose from verify)")]
    [InlineData("audit verify", "uterm audit verify", "the following arguments are required: PATH")]
    [InlineData("audit verify x --expected-seq 1", "uterm audit verify", "--expected-seq and --expected-hash must be given together")]
    [InlineData("audit verify x --expected-hash 1", "uterm audit verify", "--expected-seq and --expected-hash must be given together")]
    [InlineData("server x", "uterm server", "unrecognized arguments: x")]
    [InlineData("server --once", "uterm server", "unrecognized arguments: --once")]
    public void What_a_command_does_not_take_is_refused(string line, string name, string why)
    {
        var (status, said, errors) = Run(line.Split(' ', StringSplitOptions.RemoveEmptyEntries));
        var lines = errors.Split('\n');
        Assert.Equal((2, "", $"{name}: error: {why}"), (status, said, lines[1]));
        Assert.StartsWith($"usage: {name} [-h]", lines[0], StringComparison.Ordinal);
    }

    [Fact]
    public void To_share_the_own_terminal_takes_no_command()
    {
        if (OperatingSystem.IsWindows()) return;
        var (status, _, errors) = Run("share", "-s", "http://h", "--attach", "top");
        Assert.Equal((2, "uterm share: error: --attach shares this terminal and takes no command"), (status, errors.Split('\n')[1]));
    }

    [Fact]
    public async Task On_the_command_line_of_the_process_it_is_the_same() => Assert.Equal(2, await Root.ExecuteAsync([]));

    // --- proxy ---

    [Fact]
    public void Proxy_says_where_it_is_and_that_it_has_no_page()
    {
        var (status, said, errors) = RunningCommand.Until("warning", "proxy", "bbs.example", "23", "--bind", "127.0.0.1", "-p0", "--path=/term");
        Assert.Equal((0, "warning: no terminal page: no --frontend-dir\n"), (status, errors));
        Assert.Matches(@"\Auterm proxy  telnet://bbs\.example:23  ->  ws://127\.0\.0\.1:[1-9]\d*/term\n\z", said);
    }

    [Fact]
    public void Proxy_cannot_log_in_with_ssh() =>
        Assert.Equal((1, "", "error: --transport ssh cannot log in: this command takes no SSH credentials\n"), Run("proxy", "h", "22", "--transport", "ssh"));

    [Fact]
    public void A_port_that_somebody_has_is_an_error()
    {
        using var taken = new TcpListener(IPAddress.Loopback, 0);
        taken.Start();
        var port = $"{((IPEndPoint)taken.LocalEndpoint).Port}";
        // Use this platform's localized socket message for the same endpoint.
        using var other = new TcpListener((IPEndPoint)taken.LocalEndpoint);
        var conflict = Assert.Throws<SocketException>(() => other.Start());
        Assert.Equal(SocketError.AddressAlreadyInUse, conflict.SocketErrorCode);
        foreach (var args in new string[][] { ["proxy", "h", "23"], ["listen", "ws://h"] })
        {
            var (status, said, errors) = RunningCommand.Until("->", [.. args, "--bind", "127.0.0.1", "--port", port]);
            Assert.Equal((1, ""), (status, said));
            // Kestrel wraps the socket error, while listen reports it directly.
            var expected = args[0] == "proxy" ? "address already in use" : conflict.Message;
            Assert.Contains(expected, errors, StringComparison.OrdinalIgnoreCase);
        }
    }

    // --- listen ---

    [Fact]
    public void Listen_opens_itself_to_the_network_only_when_told_to()
    {
        var port = $"{FreePort()}";
        var (status, said, errors) = RunningCommand.Until("->", "listen", "ws://h", "--port", port);
        Assert.Equal((1, ""), (status, said));
        Assert.StartsWith("error: refusing to start", errors, StringComparison.Ordinal);
        Assert.Equal(
            (0, $"uterm listen  telnet://0.0.0.0:{port}  ->  ws://h\n", ""),
            RunningCommand.Until("->", "listen", "ws://h", "--port", port, "--allow-unauthenticated-telnet"));
        Assert.Equal((1, "", "error: --port must be non-zero\n"), Run("listen", "ws://h", "--port", "0"));
    }

    [Theory]
    [InlineData("IBM437", "\u2500", new byte[] { 0xc4 })]
    [InlineData("utf_8", "\u2500", new byte[] { 0xe2, 0x94, 0x80 })]
    [InlineData("latin-1", "\u00e9", new byte[] { 0xe9 })]
    [InlineData("ISO-8859-1", "\u00e9", new byte[] { 0xe9 })]
    public async Task Listen_shows_a_client_its_colours_and_characters(string encoding, string said, byte[] shown)
    {
        await using var desk = await TunnelDesk.OpenAsync();
        var port = FreePort();
        await using var command = new RunningCommand(
            "listen", $"ws{desk.Url[4..]}/term", "--bind", "127.0.0.1", "-p", $"{port}", "--no-iac-negotiate", $"--text-encoding={encoding}", "--color-mode=16");
        await command.SaysAsync("->");
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, port);
        var far = await desk.Opened;
        await far.SayAsync(ControlChannelCodec.EncodeTerminalData($"\u001b[38;2;255;0;0m{said}"));
        byte[] expected = [.. "\u001b[31m"u8, .. shown];
        var got = new byte[expected.Length];
        await client.GetStream().ReadExactlyAsync(got).AsTask().WaitAsync(RunningCommand.Soon);
        Assert.Equal(expected, got);
    }

    // --- audit ---

    [Fact]
    public void Audit_finds_a_whole_log_whole_and_a_changed_one_changed()
    {
        var path = Path.Combine(_directory, "chain.jsonl");
        var first = AuditChain.MakeRecord(1, AuditChain.GenesisHash, action: "login", principal: "alice");
        var second = AuditChain.MakeRecord(2, (string)first["record_hash"]!, action: "logout", principal: "alice");
        var head = (string)second["record_hash"]!;
        // Written canonically, not with JsonSerializer: an integral ts — the one reading in a
        // thousand that lands on an exact second — comes back an integer rather than a float
        // from there, and hashes to something else.
        void Write() => File.WriteAllLines(path, [CanonicalJson.Serialize(first), CanonicalJson.Serialize(second)]);
        Write();
        Assert.Equal((0, $"OK: 2 records, head seq=2 hash={head}\n", ""), Run("audit", "verify", path));
        Assert.Equal((0, $"OK: 2 records, head seq=2 hash={head}\n", ""), Run("audit", "verify", path, "--expected-seq", "2", "--expected-hash", head));
        var (status, said, _) = Run("audit", "verify", path, "--expected-seq", "3", "--expected-hash", head);
        Assert.Equal((1, true), (status, said.StartsWith("TAMPERED: ", StringComparison.Ordinal)));
        second["action"] = "hacked";
        Write();
        (status, said, _) = Run("audit", "verify", path);
        Assert.Equal((1, true), (status, said.StartsWith("TAMPERED: ", StringComparison.Ordinal) && said.EndsWith(" at seq=2\n", StringComparison.Ordinal)));
        File.WriteAllText(path, "");
        Assert.Equal((0, $"OK: 0 records, head seq=None hash=None\n", ""), Run("audit", "verify", path));
    }

    // --- server ---

    /// <summary>What it says ends up in logs: where the token is, and never the token.</summary>
    [Fact]
    public async Task Server_says_where_it_is_and_where_its_token_is()
    {
        var before = Environment.GetEnvironmentVariable("UTERM_DEV_TOKEN_PATH");
        var path = Path.Combine(_directory, "token");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", path);
        try
        {
            await using var command = new RunningCommand("server", "--host", "127.0.0.1", "--port", "0", "--frontend-dir", _directory);
            await command.SaysAsync("development token in ");
            Assert.Equal("", command.Out);
            Assert.Matches($@"\Auterm server listening on http://127\.0\.0\.1:[1-9]\d*\n(.*\n)*development token in {Regex.Escape(path)}\n\z", command.Err);
            var token = await File.ReadAllTextAsync(path);
            Assert.DoesNotContain(token, command.Err, StringComparison.Ordinal);
            var url = command.Err.Split('\n')[0].Split(' ')[^1];
            using var http = new HttpClient(new SocketsHttpHandler { UseProxy = false }) { DefaultRequestHeaders = { Authorization = new("Bearer", token) } };
            await File.WriteAllTextAsync(Path.Combine(_directory, "page.js"), "it is there");
            Assert.Equal("it is there", await http.GetStringAsync(url + "/_terminal/page.js"));
            using var made = await http.PostAsync(url + "/api/tunnels", new StringContent("""{"tunnel_type":"tcp"}""", Encoding.UTF8, "application/json"));
            // The links name the port that was chosen.
            Assert.Contains($"\"share_url\":\"{url}/", (await made.Content.ReadAsStringAsync()).Replace(" ", "", StringComparison.Ordinal), StringComparison.Ordinal);
            command.Stop();
            Assert.Equal(0, (await command.EndAsync()).Status);
        }
        finally
        {
            Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", before);
        }
    }

    [Fact]
    public void Server_needs_the_frontend_that_is_named() =>
        Assert.Equal((1, "", $"error: no frontend in {_directory}/none\n"), Run("server", "--frontend-dir", _directory + "/none"));
}
