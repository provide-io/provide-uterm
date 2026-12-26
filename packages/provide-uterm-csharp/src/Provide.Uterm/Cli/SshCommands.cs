//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Defaults;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Cli;

/// <summary>
/// <c>uterm gateway</c>, which lets people log in to a server with ssh, and <c>uterm ssh-key</c>,
/// with which they register their keys. Port of <c>cli/gateway.py</c> and <c>cli/ssh_key.py</c>.
/// </summary>
internal static class SshCommands
{
    private const string UsualId = "gateway";
    private const int DayS = 86_400;

    private static readonly string DefaultServer = $"http://{TerminalDefaults.ServerHost}:{TerminalDefaults.ServerPort}";
    private static readonly string[] ServerOptions = ["server", "ca", "token", "token-file"];
    private static readonly string[] Roles = ["viewer", "operator", "admin"];

    internal static async Task<int> GatewayAsync(string[] args, TextWriter o, Action waitForStop)
    {
        switch (args.FirstOrDefault())
        {
            case "init" when !AsksForHelp(args):
                Init(Options(args[1..], positionals: 1)["_0"], o);
                return 0;
            case "run" when !AsksForHelp(args):
                await RunAsync(Options(args[1..], positionals: 0, "server", "id", "keys", "ca", "bind", "port"), o, waitForStop).ConfigureAwait(false);
                return 0;
        }

        o.WriteLine("uterm gateway — let people log in to a server with ssh");
        o.WriteLine("  init DIR    make the key that signs the gateway's passes and its SSH host key; never overwrites a file");
        o.WriteLine("  run         let people in whose key is registered at the server, and open their sessions");
        o.WriteLine("    --server URL  the server; https, or http to this machine");
        o.WriteLine("    --id ID       the id of this gateway in the server's configuration");
        o.WriteLine("    --keys DIR    the directory made by 'init'");
        o.WriteLine("    --ca FILE     the authority of the server's certificate, if private");
        o.WriteLine($"    --bind ADDR   address to listen at (default {TerminalDefaults.BindAll})");
        o.WriteLine($"    --port PORT   port to listen at (default {TerminalDefaults.GatewaySshPort})");
        return AsksForHelp(args) ? 0 : throw new ArgumentException("gateway needs an action: init or run");
    }

    internal static async Task<int> SshKeyAsync(string[] args, TextWriter o)
    {
        if (!AsksForHelp(args))
        {
            switch (args.FirstOrDefault())
            {
                case "add":
                    await AddAsync(Options(args[1..], positionals: 1, [.. ServerOptions, "name", "subject", "role", "days"]), o).ConfigureAwait(false);
                    return 0;
                case "list":
                    var asked = Options(args[1..], positionals: 0, [.. ServerOptions, "all"]);
                    Show(await AskAsync(asked, HttpMethod.Get, asked.ContainsKey("all") ? "?all=true" : "").ConfigureAwait(false), o);
                    return 0;
                case "remove":
                    await RemoveAsync(Options(args[1..], positionals: 1, ServerOptions), o).ConfigureAwait(false);
                    return 0;
            }
        }

        o.WriteLine("uterm ssh-key — the keys you log in with through an SSH gateway");
        o.WriteLine("  add FILE    register a public key, as in ~/.ssh/id_ed25519.pub");
        o.WriteLine("    --name NAME        what to call it (default: the key's comment)");
        o.WriteLine("    --subject SUBJECT  for an admin: the person or program the key is for");
        o.WriteLine("    --role ROLE        for an admin: what the key may do: viewer, operator or admin");
        o.WriteLine("    --days DAYS        for an admin: how long the key is good");
        o.WriteLine("  list        show your keys");
        o.WriteLine("    --all              for an admin: those of the tenant or, without one, everybody's");
        o.WriteLine("  remove KEY  remove a key and end its connections; its fingerprint, SHA256:..., or the file of the public key");
        o.WriteLine("  All of them take:");
        o.WriteLine($"    --server, -s URL   the server (default {DefaultServer})");
        o.WriteLine("    --ca FILE          the authority of its certificate, if private");
        o.WriteLine("    --token TOKEN      your token");
        o.WriteLine("    --token-file FILE  the file of your token (default: where uterm keeps it)");
        return AsksForHelp(args) ? 0 : throw new ArgumentException("ssh-key needs an action: add, list or remove");
    }

    private static bool AsksForHelp(string[] args) => args.Any(one => one is "-h" or "--help");

    /// <summary>What was given, if it is no more than <paramref name="known"/> and as many words as are asked for.</summary>
    private static Dictionary<string, string> Options(string[] args, int positionals, params string[] known)
    {
        var given = Root.ParseFlags(args);
        if (given.Keys.FirstOrDefault(name => !name.StartsWith('_') && !known.Contains(name)) is { } unknown) throw new ArgumentException($"unrecognized argument --{unknown}");
        var words = given.Keys.Count(name => name.StartsWith('_'));
        return words == positionals ? given : throw new ArgumentException(words < positionals ? "an argument is missing: see --help" : "too many arguments: see --help");
    }

    private static string Needed(Dictionary<string, string> given, string name) =>
        given.GetValueOrDefault(name) ?? throw new ArgumentException($"--{name} is required");

    // --- the gateway ---

    /// <summary>Make both keys, and say what the server and the clients have to know.</summary>
    private static void Init(string directory, TextWriter o)
    {
        var keys = GatewayKeys.Create(directory);
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory)));
        o.WriteLine($"The keys are in {directory}. Keep them where nobody else can read them.\n");
        o.WriteLine("Lines for the configuration of the server:\n");
        o.WriteLine($"[[auth.gateways]]\nid = \"{(GatewayRules.IsGatewayId(name) ? name : UsualId)}\"\npublic_key = \"\"\"\n{keys.PublicPem}\"\"\"\n");
        o.WriteLine($"The fingerprint of the host key, for people who connect: {keys.HostKeyFingerprint}");
        o.WriteLine($"The same for a known_hosts, after the name of the host:\n{keys.HostKeyLine}");
    }

    /// <summary>Serve SSH until told to stop.</summary>
    private static async Task RunAsync(Dictionary<string, string> given, TextWriter o, Action waitForStop)
    {
        var (url, id, directory) = (Needed(given, "server"), Needed(given, "id"), Needed(given, "keys"));
        var bind = given.GetValueOrDefault("bind", TerminalDefaults.BindAll);
        var port = given.TryGetValue("port", out var written) ? Whole("port", written, IPEndPoint.MaxPort) : TerminalDefaults.GatewaySshPort;
        var keys = GatewayKeys.Load(directory);
        using var server = new ServerClient(url, id, keys.PassKey, given.GetValueOrDefault("ca"));
        try
        {
            // The answer says nothing about any key: it is asked whether there is such a door.
            await server.IsKnownAsync(new(keys.HostKeyFingerprint, TerminalDefaults.ServerHost), CancellationToken.None).ConfigureAwait(false);
        }
        catch (NoSshLoginException)
        {
            throw new ArgumentException($"{server.Url} has no SSH login");
        }
        catch (NoAnswerException)
        {
            // It may start later than its gateway.
        }

        var address = IPAddress.TryParse(bind, out var literal) ? literal : (await Dns.GetHostAddressesAsync(bind).ConfigureAwait(false))[0];
        using var listener = new TcpListener(address, port);
        listener.Start();
        o.WriteLine($"uterm gateway  ssh://{new IPEndPoint(address, ((IPEndPoint)listener.LocalEndpoint).Port)}  ->  {server.Url}");
        o.WriteLine($"host key  {keys.HostKeyFingerprint}");
        o.Flush();
        using var stopping = new CancellationTokenSource();
        var serving = new SshGateway(server, keys).ServeAsync(listener, stopping.Token);
        await Task.Run(waitForStop).ConfigureAwait(false);
        await stopping.CancelAsync().ConfigureAwait(false);
        await serving.ConfigureAwait(false);
    }

    private static int Whole(string name, string written, int most) =>
        int.TryParse(written, NumberStyles.None, CultureInfo.InvariantCulture, out var number) && number <= most
            ? number
            : throw new ArgumentException($"--{name} must be a number from 0 to {most}, got: {written}");

    // --- the keys ---

    private static async Task AddAsync(Dictionary<string, string> given, TextWriter o)
    {
        var file = given["_0"];
        var line = ReadKey(file);
        var comment = line.Split((char[]?)null, 3, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).ElementAtOrDefault(2);
        var name = given.GetValueOrDefault("name");
        var body = new Dictionary<string, object>
        {
            ["public_key"] = SshPublicKey.Parse(line).Text,
            ["name"] = string.IsNullOrEmpty(name) ? PlainText.NameOfKey(comment ?? "") ?? Path.GetFileNameWithoutExtension(file) : name,
        };
        string?[] forOthers = [given.GetValueOrDefault("subject"), given.GetValueOrDefault("role"), given.GetValueOrDefault("days")];
        if (forOthers.Any(one => one is not null))
        {
            if (forOthers is not [{ } subject, { } role, { } days]) throw new ArgumentException("a key for somebody else needs --subject, --role and --days");
            if (!Roles.Contains(role)) throw new ArgumentException($"--role must be viewer, operator or admin, got: {role}");
            (body["subject"], body["role"], body["expires_in_s"]) = (subject, role, (long)Whole("days", days, int.MaxValue) * DayS);
        }

        Show([await AskAsync(given, HttpMethod.Post, "", body).ConfigureAwait(false)], o);
    }

    private static async Task RemoveAsync(Dictionary<string, string> given, TextWriter o)
    {
        var fingerprint = given["_0"];
        if (!fingerprint.StartsWith("SHA256:", StringComparison.Ordinal)) fingerprint = SshPublicKey.Parse(ReadKey(fingerprint)).Fingerprint;
        await AskAsync(given, HttpMethod.Delete, $"/{Uri.EscapeDataString(fingerprint)}").ConfigureAwait(false);
        o.WriteLine($"removed {fingerprint}");
    }

    /// <summary>The line in <paramref name="file"/>, once it is known to be a public key: a private one never leaves this machine.</summary>
    private static string ReadKey(string file)
    {
        using var open = File.OpenRead(InHome(file));
        var held = new byte[SshPublicKey.MaxLineBytes + 1];
        var line = Encoding.UTF8.GetString(held, 0, open.ReadAtLeast(held, held.Length, throwOnEndOfStream: false));
        try
        {
            SshPublicKey.Parse(line);
        }
        catch (SshKeyTextException unusable)
        {
            throw new ArgumentException($"{file}: {unusable.Message}");
        }

        return line;
    }

    private static string InHome(string file) =>
        file.StartsWith("~/", StringComparison.Ordinal) ? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), file[2..]) : file;

    private static string? Token(Dictionary<string, string> given)
    {
        if (given.GetValueOrDefault("token") is { Length: > 0 } token) return token;
        var file = InHome(given.GetValueOrDefault("token-file") ?? TerminalDefaults.TokenFile());
        return File.Exists(file) ? File.ReadAllText(file).Trim() : null;
    }

    /// <summary>What the server answers; an answer that is a refusal ends the command.</summary>
    private static async Task<JsonElement> AskAsync(Dictionary<string, string> given, HttpMethod method, string path, object? body = null)
    {
        if (Token(given) is not { Length: > 0 } token) throw new ArgumentException("sign in first: give --token or --token-file");
        var (origin, url) = ServerClient.AddressOf(given.GetValueOrDefault("server", DefaultServer));
        using var http = ServerClient.Http(given.GetValueOrDefault("ca"));
        HttpStatusCode status;
        JsonElement answer;
        try
        {
            (status, answer) = await ServerClient.AskAsync(http, method, $"{url}/api/ssh-keys{path}", $"Bearer {token}", body).ConfigureAwait(false);
        }
        catch (NoAnswerException)
        {
            throw new ArgumentException($"{origin} does not answer");
        }

        if (status == HttpStatusCode.OK) return answer;
        var detail = answer.ValueKind == JsonValueKind.Object && answer.TryGetProperty("detail", out var said) ? said.ToString() : "";
        if (status == HttpStatusCode.NotFound && method != HttpMethod.Delete) detail = "this server has no SSH gateway";
        throw new ArgumentException(PlainText.WithoutControls(detail.Length > 0 ? detail : $"the server answers {(int)status}"));
    }

    private static void Show(JsonElement keys, TextWriter o) => Show([.. keys.EnumerateArray()], o);

    private static void Show(IReadOnlyCollection<JsonElement> keys, TextWriter o)
    {
        if (keys.Count == 0) o.WriteLine("no keys");
        foreach (var key in keys)
        {
            o.WriteLine(PlainText.WithoutControls($"{key.GetProperty("fingerprint")}  {key.GetProperty("name")}"));
            var expires = key.GetProperty("expires_at");
            var until = expires.ValueKind == JsonValueKind.Null ? "" : $", until {DateTimeOffset.FromUnixTimeSeconds((long)expires.GetDouble()):yyyy-MM-dd}";
            var refused = key.GetProperty("refused").GetString() switch
            {
                null => "",
                "idle_key" => "; NOT GOOD until its holder signs in",
                "expired_key" => "; EXPIRED",
                var other => $"; {other}",
            };
            var tenant = key.GetProperty("tenant_id").GetString() is { } of ? $" of {of}" : "";
            o.WriteLine(PlainText.WithoutControls($"    {key.GetProperty("subject_id")}{tenant} ({key.GetProperty("role")}){until}{refused}"));
        }
    }
}
