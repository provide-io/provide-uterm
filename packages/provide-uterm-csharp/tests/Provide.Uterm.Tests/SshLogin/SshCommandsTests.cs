//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Crypto.Utilities;
using Org.BouncyCastle.Security;
using Provide.Uterm.Cli;
using Provide.Uterm.Hub;
using Provide.Uterm.SshLogin;
using Provide.Uterm.Tests.Cli;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary><c>uterm gateway</c> and <c>uterm ssh-key</c> as somebody types them, and the whole way from an SSH client to a session.</summary>
public sealed class SshCommandsTests : IAsyncLifetime
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(30);

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-commands-").FullName;
    private C100Server? _server;

    public Task InitializeAsync() => Task.CompletedTask;

    public async Task DisposeAsync()
    {
        if (_server is not null) await _server.DisposeAsync();
        Directory.Delete(_directory, recursive: true);
    }

    private string InDirectory(string name) => Path.Combine(_directory, name);

    private static (int Status, string Out, string Err) Run(params string[] args)
    {
        var (o, e) = (new StringWriter(), new StringWriter());
        return (Root.Execute(args, o, e), o.ToString(), e.ToString());
    }

    private static void Fails(string why, params string[] args)
    {
        var (status, _, said) = Run(args);
        Assert.Equal((1, $"error: {why}\n"), (status, said.ReplaceLineEndings("\n")));
    }

    /// <summary>A server that knows the gateway in <paramref name="keys"/>, and has run for a while.</summary>
    private async Task<C100Server> ServeAsync(GatewayKeys keys, bool runs = false)
    {
        var now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        var clock = new ManualClock(now - 60);
        _server = await C100Server.StartAsync(new()
        {
            Clock = clock,
            Configure = config =>
            {
                config.Sessions[^1].AutoStart = runs;
                config.Auth.Gateways = [new("office", keys.PublicPem)];
            },
            Deps = (config, hub) => C100Server.Default(config, hub, clock: clock),
        });
        clock.SetWall(now);
        return _server;
    }

    /// <summary>A new key of somebody, in the two files that ssh-keygen would make.</summary>
    private string NewKeyFile(string name = "id", string comment = "alice on her laptop")
    {
        var key = new Ed25519PrivateKeyParameters(new SecureRandom());
        File.WriteAllText(InDirectory(name), PemEncoding.WriteString("OPENSSH PRIVATE KEY", OpenSshPrivateKeyUtilities.EncodePrivateKey(key)) + "\n");
        if (!OperatingSystem.IsWindows()) File.SetUnixFileMode(InDirectory(name), UnixFileMode.UserRead | UnixFileMode.UserWrite);
        File.WriteAllText(InDirectory(name + ".pub"), $"ssh-ed25519 {Convert.ToBase64String(OpenSshPublicKeyUtilities.EncodePublicKey(key.GeneratePublicKey()))} {comment}\n");
        return InDirectory(name + ".pub");
    }

    private static string FingerprintOf(string file) => SshPublicKey.Parse(File.ReadAllText(file)).Fingerprint;

    // --- the gateway ---

    [Fact]
    public void Init_says_what_the_server_and_the_clients_have_to_know()
    {
        var (status, said, _) = Run("gateway", "init", InDirectory("office") + Path.DirectorySeparatorChar);
        var keys = GatewayKeys.Load(InDirectory("office"));
        Assert.Equal(0, status);
        Assert.Contains($"\n[[auth.gateways]]\nid = \"office\"\npublic_key = \"\"\"\n{keys.PublicPem}\"\"\"\n", said, StringComparison.Ordinal);
        Assert.Contains($"for people who connect: {keys.HostKeyFingerprint}", said, StringComparison.Ordinal);
        Assert.Contains($"after the name of the host:\n{keys.HostKeyLine}", said, StringComparison.Ordinal);
        Assert.DoesNotContain("PRIVATE", said, StringComparison.Ordinal);
        Assert.Contains("\nid = \"gateway\"\n", Run("gateway", "init", InDirectory("My Office")).Out, StringComparison.Ordinal);
        Fails($"{InDirectory("office")}{Path.DirectorySeparatorChar}gateway_key.pem is there already, and stays as it is", "gateway", "init", InDirectory("office"));
    }

    [Theory]
    [InlineData("gateway", "uterm gateway: error: the following arguments are required: ACTION")]
    [InlineData("gateway stay", "uterm gateway: error: argument ACTION: invalid choice: 'stay' (choose from init, run)")]
    [InlineData("gateway init", "uterm gateway init: error: the following arguments are required: DIR")]
    [InlineData("gateway init a b", "uterm gateway init: error: unrecognized arguments: b")]
    [InlineData("gateway init a --force=1", "uterm gateway init: error: unrecognized arguments: --force=1")]
    [InlineData("gateway run", "uterm gateway run: error: the following arguments are required: --server, --id, --keys")]
    [InlineData("gateway run --server http://localhost --id office", "uterm gateway run: error: the following arguments are required: --keys")]
    [InlineData("gateway run -s http://localhost --id office --keys nowhere", "uterm gateway run: error: the following arguments are required: --server")]
    [InlineData("gateway run --server http://localhost --id office --keys nowhere --port 65536", "uterm gateway run: error: argument --port: must be from 0 to 65535, got 65536")]
    [InlineData("gateway run --server http://localhost --id office --keys nowhere --port x", "uterm gateway run: error: argument --port: invalid int value: 'x'")]
    [InlineData("ssh-key", "uterm ssh-key: error: the following arguments are required: ACTION")]
    [InlineData("ssh-key list x", "uterm ssh-key list: error: unrecognized arguments: x")]
    [InlineData("ssh-key remove", "uterm ssh-key remove: error: the following arguments are required: KEY")]
    [InlineData("ssh-key add a --role owner", "uterm ssh-key add: error: argument --role: invalid choice: 'owner' (choose from viewer, operator, admin)")]
    public void What_cannot_be_meant_is_refused(string line, string why)
    {
        var (status, said, errors) = Run(line.Split(' '));
        var lines = errors.ReplaceLineEndings("\n").Split('\n');
        Assert.Equal((2, "", why), (status, said, lines[1]));
        Assert.StartsWith("usage: " + why.Split(": error")[0], lines[0], StringComparison.Ordinal);
    }

    /// <summary>One action's help says what that action takes, and not what another does.</summary>
    [Theory]
    [InlineData("gateway init", "DIR", "--")]
    [InlineData("gateway run", "--keys DIR", "DIR where")]
    [InlineData("ssh-key add", "--days DAYS", "--all")]
    [InlineData("ssh-key list", "--all", "--days")]
    [InlineData("ssh-key remove", "KEY", "--all")]
    public void The_help_of_an_action_is_its_own(string line, string has, string hasNot)
    {
        var (status, help, _) = Run([.. line.Split(' '), "--help"]);
        Assert.Equal(0, status);
        help = help.Replace("-h, --help", "", StringComparison.Ordinal);
        Assert.StartsWith($"usage: uterm {line} ", help, StringComparison.Ordinal);
        Assert.Contains(has, help, StringComparison.Ordinal);
        Assert.DoesNotContain(hasNot, help, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Run_says_what_is_wrong_before_it_begins()
    {
        await using var desk = await Desk.OpenAsync();
        desk.Key = _ => (404, """{"detail":"Not Found"}""");
        GatewayKeys.Create(InDirectory("office"));
        string[] With(params string[] changed) => ["gateway", "run", "--keys", InDirectory("office"), "--id", "office", "--bind", "127.0.0.1", "--port", "0", "--server", desk.Url, .. changed];
        Fails("the server's address must be https, unless its host is loopback", With("--server", "http://uterm.example.com"));
        Fails("a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -", With("--id", "Office"));
        Fails($"{desk.Url} has no SSH login", With());
        Assert.Equal(1, Run(With("--keys", InDirectory("nowhere"))).Status);
        Assert.Equal(1, Run(With("--ca", InDirectory("nowhere"))).Status);

        // One that does not answer yet is no reason not to begin, but a port that is taken is.
        desk.Key = _ => (503, "{}");
        using var taken = new TcpListener(IPAddress.Loopback, 0);
        taken.Start();
        Assert.Equal(1, Run(With("--port", ((IPEndPoint)taken.LocalEndpoint).Port.ToString(CultureInfo.InvariantCulture))).Status);
    }

    /// <summary>A gateway that runs as somebody started it, until it is disposed.</summary>
    private sealed class Running(RunningCommand command) : IAsyncDisposable
    {
        internal int Port { get; private init; }

        internal string Said => command.Out;

        internal static async Task<Running> StartAsync(string server, string keys, string bind = "127.0.0.1")
        {
            var command = new RunningCommand(
                "gateway", "run", "--server", server, "--id", "office", "--keys", keys, "--bind", bind, "--port", "0");
            await command.SaysAsync("host key  ");
            Assert.False(command.IsOver, command.Err);
            return new Running(command) { Port = int.Parse(command.Out.Split("  ->")[0].Split(':')[^1], CultureInfo.InvariantCulture) };
        }

        public ValueTask DisposeAsync() => command.DisposeAsync();
    }

    [Fact]
    public async Task Run_says_where_it_is_and_whom_it_serves()
    {
        await using var desk = await Desk.OpenAsync();
        var keys = GatewayKeys.Create(InDirectory("office"));
        await using var running = await Running.StartAsync(desk.Url, InDirectory("office"), "localhost");
        Assert.Matches($@"\Auterm gateway  ssh://(127\.0\.0\.1|\[::1\]):{running.Port}  ->  {desk.Url}\r?\nhost key  ", running.Said);
        Assert.EndsWith(keys.HostKeyFingerprint, running.Said.TrimEnd(), StringComparison.Ordinal);

        // It asks for the key of its own host, which nobody can log in with.
        Assert.Equal(keys.HostKeyFingerprint, Assert.Single(desk.Passes).Fingerprint);
    }

    // --- the keys ---

    [Fact]
    public async Task A_person_adds_sees_and_removes_a_key()
    {
        var server = await ServeAsync(GatewayKeys.Create(InDirectory("office")));
        var file = NewKeyFile();
        string[] who = ["--server", server.BaseUrl, "--token", server.Token("alice", "operator")];
        Assert.Equal((0, "no keys\n", ""), Lines(Run(["ssh-key", "list", .. who])));
        var shown = $"{FingerprintOf(file)}  alice on her laptop\n    alice (operator)\n";
        Assert.Equal((0, shown, ""), Lines(Run(["ssh-key", "add", file, .. who])));

        await File.WriteAllTextAsync(InDirectory("token"), server.Token("alice", "operator") + "\n");
        Assert.Equal((0, shown, ""), Lines(Run("ssh-key", "list", "-s", server.BaseUrl, "--token-file", InDirectory("token"))));
        Fails("this key is registered already", ["ssh-key", "add", file, .. who]);
        Assert.Equal((0, $"removed {FingerprintOf(file)}\n", ""), Lines(Run(["ssh-key", "remove", file, .. who])));
        Assert.Equal((0, "no keys\n", ""), Lines(Run(["ssh-key", "list", .. who])));
        Assert.Equal(1, Run(["ssh-key", "remove", FingerprintOf(file), .. who]).Status);
    }

    private static (int Status, string Out, string Err) Lines((int Status, string Out, string Err) ran) => (ran.Status, ran.Out.ReplaceLineEndings("\n"), ran.Err);

    [Fact]
    public async Task A_key_has_the_name_that_is_given_or_its_own_or_that_of_its_file()
    {
        var server = await ServeAsync(GatewayKeys.Create(InDirectory("office")));
        string[] who = ["--server", server.BaseUrl, "--token", server.Token("alice", "operator")];
        foreach (var (file, given, name) in new[] { ("one", new[] { "--name", "mine" }, "mine"), ("two", [], "two") })
        {
            var path = NewKeyFile(file, comment: "");
            Assert.StartsWith($"{FingerprintOf(path)}  {name}\n", Lines(Run(["ssh-key", "add", path, .. given, .. who])).Out, StringComparison.Ordinal);
        }
    }

    [Fact]
    public async Task An_admin_adds_a_key_for_a_program_and_sees_those_of_all()
    {
        var server = await ServeAsync(GatewayKeys.Create(InDirectory("office")));
        string[] who = ["--server", server.BaseUrl, "--token", server.AdminToken];
        var file = NewKeyFile();
        var until = DateTimeOffset.UtcNow.AddDays(30).ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
        Assert.Matches(
            $@"\n    backup \(operator\), until {until[..8]}\d\d\n\z",
            Lines(Run(["ssh-key", "add", file, "--subject", "backup", "--role", "operator", "--days", "30", .. who])).Out);
        Assert.Equal("no keys\n", Lines(Run(["ssh-key", "list", .. who])).Out);
        Assert.Contains("backup (operator)", Run(["ssh-key", "list", "--all", .. who]).Out, StringComparison.Ordinal);
        Fails("a key for somebody else needs --subject, --role and --days", ["ssh-key", "add", file, "--subject", "backup", .. who]);
    }

    [Theory]
    [InlineData("null", "null", "alice (operator)")]
    [InlineData("0", "\"idle_key\"", "alice (operator), until 1970-01-01; NOT GOOD until its holder signs in")]
    [InlineData("86400.5", "\"expired_key\"", "alice (operator), until 1970-01-02; EXPIRED")]
    [InlineData("null", "\"something\\u202e\"", "alice (operator); something")]
    public async Task What_is_the_matter_with_a_key_is_shown(string expires, string refused, string shown)
    {
        await using var desk = await Kept($$"""[{"fingerprint":"SHA256:x","name":"a\u0007b","subject_id":"alice","tenant_id":null,"role":"operator","expires_at":{{expires}},"refused":{{refused}}}]""");
        Assert.Equal((0, $"SHA256:x  ab\n    {shown}\n", ""), Lines(Run("ssh-key", "list", "--server", desk.Url, "--token", "x")));
    }

    [Fact]
    public async Task A_key_of_a_tenant_says_so()
    {
        await using var desk = await Kept("""[{"fingerprint":"f","name":"n","subject_id":"alice","tenant_id":"acme","role":"viewer","expires_at":null,"refused":null}]""");
        Assert.EndsWith("    alice of acme (viewer)\n", Lines(Run("ssh-key", "list", "--server", desk.Url, "--token", "x")).Out, StringComparison.Ordinal);
    }

    private static async Task<Desk> Kept(string answer, int status = 200)
    {
        var desk = await Desk.OpenAsync();
        desk.Keys = () => (status, answer);
        return desk;
    }

    [Theory]
    [InlineData(404, """{"detail":"Not Found"}""", "this server has no SSH gateway")]
    [InlineData(403, """{"detail":"for\u001b admins"}""", "for admins")]
    [InlineData(500, "[]", "the server answers 500")]
    [InlineData(500, """{"detail":""}""", "the server answers 500")]
    public async Task What_the_server_refuses_is_told(int status, string body, string why)
    {
        await using var desk = await Kept(body, status);
        Fails(why, "ssh-key", "list", "--server", desk.Url, "--token", "x");
    }

    [Fact]
    public async Task What_is_wrong_here_is_told_before_anybody_is_asked()
    {
        await using var desk = await Kept("no JSON");
        Fails($"{desk.Url} does not answer", "ssh-key", "list", "--server", desk.Url, "--token", "x");
        Fails("sign in first: give --token or --token-file", "ssh-key", "list", "--token-file", InDirectory("nowhere"));
        Fails("the server's address must be https, unless its host is loopback", "ssh-key", "list", "--server", "http://uterm.example.com", "--token", "x");
        NewKeyFile();
        Fails(
            $"{InDirectory("id")}: this is a private key, which nobody but its owner may see: make a new key pair, and add the file that ends in .pub",
            "ssh-key", "add", InDirectory("id"), "--server", desk.Url, "--token", "x");
        Assert.Equal(1, Run("ssh-key", "add", "~/there/is/no/such/file.pub", "--token", "x").Status);
    }

    // --- the whole way ---

    [Fact]
    public async Task Somebody_with_the_ssh_of_their_system_works_in_a_session()
    {
        const string ssh = "/usr/bin/ssh";
        if (!File.Exists(ssh)) return;
        var keys = GatewayKeys.Create(InDirectory("office"));
        var server = await ServeAsync(keys, runs: true);
        await using var running = await Running.StartAsync(server.BaseUrl, InDirectory("office"));
        await File.WriteAllTextAsync(InDirectory("known_hosts"), $"[127.0.0.1]:{running.Port} {keys.HostKeyLine}\n");
        var file = NewKeyFile();
        string[] who = ["--server", server.BaseUrl, "--token", server.Token("alice", "operator")];

        // A key that nobody knows is refused, with the way to make it known.
        var (status, _, said) = await SshAsync(ssh, running.Port, "demo", null, "");
        Assert.Equal(255, status);
        Assert.Contains($"The key {FingerprintOf(file)} is not known here", said, StringComparison.Ordinal);
        Assert.Contains($"Sign in and look at {server.BaseUrl}/app/ssh-keys", said, StringComparison.Ordinal);

        Assert.Equal(0, Run(["ssh-key", "add", file, .. who]).Status);
        (status, var shown, said) = await SshAsync(ssh, running.Port, "nobody", "Number, or q to leave: ", "q\r");
        Assert.Equal(0, status);
        Assert.Contains("Signed in as alice (operator)\r\nThe sessions you may open:\r\n", shown, StringComparison.Ordinal);
        Assert.Contains("(demo)", shown, StringComparison.Ordinal);

        // In the session they see its screen, and are out of it when their key is removed.
        var visit = SshAsync(ssh, running.Port, "demo", "\u001b[!p\u001b[2J\u001b[H", null, () => Run(["ssh-key", "remove", file, .. who]));
        (status, shown, _) = await visit;
        Assert.Equal(1, status);
        Assert.Contains("\r\nThe server has ended this connection: ", shown, StringComparison.Ordinal);
    }

    /// <summary>Runs ssh, and once it shows <paramref name="until"/>, types <paramref name="typed"/> or does something else.</summary>
    private async Task<(int Status, string Shown, string Said)> SshAsync(string ssh, int port, string user, string? until, string? typed, Action? then = null)
    {
        var start = new ProcessStartInfo(ssh) { RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var word in new[]
        {
            "-tt", "-F", "/dev/null", "-i", InDirectory("id"), "-p", port.ToString(CultureInfo.InvariantCulture), "-l", user, "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none",
            "-o", $"UserKnownHostsFile={InDirectory("known_hosts")}", "-o", "GlobalKnownHostsFile=/dev/null", "-o", "StrictHostKeyChecking=yes", "-o", "PasswordAuthentication=no", "-o", "LogLevel=INFO", "127.0.0.1",
        })
        {
            start.ArgumentList.Add(word);
        }

        start.Environment.Clear();
        start.Environment["TERM"] = "xterm-256color";
        start.Environment["HOME"] = _directory;
        using var process = Process.Start(start)!;
        using var late = new CancellationTokenSource(Limit);
        try
        {
            var said = process.StandardError.ReadToEndAsync(late.Token);
            var shown = new StringBuilder();
            var piece = new char[4096];
            while (await process.StandardOutput.ReadAsync(piece, late.Token) is > 0 and var count)
            {
                shown.Append(piece, 0, count);
                if (until is null || !shown.ToString().Contains(until, StringComparison.Ordinal)) continue;
                until = null;
                if (typed is not null) await process.StandardInput.WriteAsync(typed);
                await process.StandardInput.FlushAsync(late.Token);
                then?.Invoke();
            }

            await process.WaitForExitAsync(late.Token);
            return (process.ExitCode, shown.ToString(), await said);
        }
        finally
        {
            if (!process.HasExited) process.Kill();
        }
    }
}
