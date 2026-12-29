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
using Provide.Uterm.TunnelClient;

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

    /// <summary>What all of <c>uterm ssh-key</c> take.</summary>
    private static readonly Argument[] ServerArguments =
    [
        new("--server", $"the server (default: {DefaultServer})", "URL", "-s", Default: DefaultServer),
        new("--ca", "the authority of its certificate, if private", "FILE"),
        new("--token", "your token", "TOKEN"),
        new("--token-file", "the file of your token (default: where uterm keeps it)", "FILE"),
    ];

    internal static readonly Command Gateway = new(
        "gateway",
        "let people log in to a server with ssh",
        "",
        [],
        Actions:
        [
            new(
                "init",
                "make the gateway's two keys",
                "Make the key that signs the gateway's passes and its SSH host key. Never overwrites a file.",
                [new("DIR", "where the keys go")],
                Init),
            new(
                "run",
                "serve SSH in front of a server",
                "Let people in whose key is registered at the server, and open their sessions.",
                [
                    new("--server", "the server; https, or http to this machine", "URL", IsRequired: true),
                    new("--id", "the id of this gateway in the server's configuration", "ID", IsRequired: true),
                    new("--keys", "the directory made by 'init'", "DIR", IsRequired: true),
                    new("--ca", "the authority of the server's certificate, if private", "FILE"),
                    new("--bind", $"address to listen at (default: {TerminalDefaults.BindAll})", "ADDR", Default: TerminalDefaults.BindAll),
                    new("--port", $"port to listen at (default: {TerminalDefaults.GatewaySshPort})", "PORT", Kind: ArgumentKind.Whole, Default: $"{TerminalDefaults.GatewaySshPort}", Least: 0, Most: IPEndPoint.MaxPort),
                ],
                RunAsync),
        ]);

    internal static readonly Command SshKey = new(
        "ssh-key",
        "the keys you log in with through an SSH gateway",
        "",
        [],
        Actions:
        [
            new(
                "add",
                "register a public key",
                "",
                [
                    new("FILE", "the public key, as in ~/.ssh/id_ed25519.pub"),
                    new("--name", "what to call it (default: the key's comment)", "NAME"),
                    new("--subject", "for an admin: the person or program the key is for", "SUBJECT"),
                    new("--role", "for an admin: what the key may do", Choices: ["viewer", "operator", "admin"]),
                    new("--days", "for an admin: how long the key is good", "DAYS", Kind: ArgumentKind.Whole, Least: 0, Most: int.MaxValue),
                    .. ServerArguments,
                ],
                AddAsync),
            new(
                "list",
                "show your keys",
                "",
                [new("--all", "for an admin: those of the tenant or, without one, everybody's", Kind: ArgumentKind.Switch), .. ServerArguments],
                ListAsync),
            new(
                "remove",
                "remove a key and end its connections",
                "",
                [new("KEY", "its fingerprint, SHA256:..., or the file of the public key"), .. ServerArguments],
                RemoveAsync),
        ]);

    // --- the gateway ---

    /// <summary>Make both keys, and say what the server and the clients have to know.</summary>
    private static Task<int> Init(Given given, TextWriter o, TextWriter e)
    {
        var directory = given.Needed("DIR");
        var keys = GatewayKeys.Create(directory);
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory)));
        o.WriteLine($"The keys are in {directory}. Keep them where nobody else can read them.\n");
        o.WriteLine("Lines for the configuration of the server:\n");
        o.WriteLine($"[[auth.gateways]]\nid = \"{(GatewayRules.IsGatewayId(name) ? name : UsualId)}\"\npublic_key = \"\"\"\n{keys.PublicPem}\"\"\"\n");
        o.WriteLine($"The fingerprint of the host key, for people who connect: {keys.HostKeyFingerprint}");
        o.WriteLine($"The same for a known_hosts, after the name of the host:\n{keys.HostKeyLine}");
        return Task.FromResult(0);
    }

    /// <summary>Serve SSH until told to stop.</summary>
    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var stopped = Root.StoppedAsync();
        var bind = given.Needed("--bind");
        var keys = GatewayKeys.Load(given.Needed("--keys"));
        using var server = new ServerClient(given.Needed("--server"), given.Needed("--id"), keys.PassKey, given.Text("--ca"));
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
        using var listener = new TcpListener(address, given.Port("--port"));
        listener.Start();
        o.WriteLine($"uterm gateway  ssh://{new IPEndPoint(address, ((IPEndPoint)listener.LocalEndpoint).Port)}  ->  {server.Url}");
        o.WriteLine($"host key  {keys.HostKeyFingerprint}");
        o.Flush();
        using var stopping = new CancellationTokenSource();
        var serving = new SshGateway(server, keys).ServeAsync(listener, stopping.Token);
        await stopped.ConfigureAwait(false);
        await stopping.CancelAsync().ConfigureAwait(false);
        await serving.ConfigureAwait(false);
        return 0;
    }

    // --- the keys ---

    private static async Task<int> AddAsync(Given given, TextWriter o, TextWriter e)
    {
        var file = given.Needed("FILE");
        var line = ReadKey(file);
        var comment = line.Split((char[]?)null, 3, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).ElementAtOrDefault(2);
        var name = given.Text("--name");
        var body = new Dictionary<string, object>
        {
            ["public_key"] = SshPublicKey.Parse(line).Text,
            ["name"] = string.IsNullOrEmpty(name) ? PlainText.NameOfKey(comment ?? "") ?? Path.GetFileNameWithoutExtension(file) : name,
        };
        string?[] forOthers = [given.Text("--subject"), given.Text("--role"), given.Text("--days")];
        if (forOthers.Any(one => one is not null))
        {
            if (forOthers is not [{ } subject, { } role, { }]) throw new ArgumentException("a key for somebody else needs --subject, --role and --days");
            (body["subject"], body["role"], body["expires_in_s"]) = (subject, role, given.Whole("--days") * DayS);
        }

        Show([await AskAsync(given, HttpMethod.Post, "", body).ConfigureAwait(false)], o);
        return 0;
    }

    private static async Task<int> ListAsync(Given given, TextWriter o, TextWriter e)
    {
        Show([.. (await AskAsync(given, HttpMethod.Get, given.Has("--all") ? "?all=true" : "").ConfigureAwait(false)).EnumerateArray()], o);
        return 0;
    }

    private static async Task<int> RemoveAsync(Given given, TextWriter o, TextWriter e)
    {
        var fingerprint = given.Needed("KEY");
        if (!fingerprint.StartsWith("SHA256:", StringComparison.Ordinal)) fingerprint = SshPublicKey.Parse(ReadKey(fingerprint)).Fingerprint;
        await AskAsync(given, HttpMethod.Delete, $"/{Uri.EscapeDataString(fingerprint)}").ConfigureAwait(false);
        o.WriteLine($"removed {fingerprint}");
        return 0;
    }

    /// <summary>The line in <paramref name="file"/>, once it is known to be a public key: a private one never leaves this machine.</summary>
    private static string ReadKey(string file)
    {
        using var open = File.OpenRead(TunnelRegistration.InHome(file));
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

    /// <summary>What the server answers; an answer that is a refusal ends the command.</summary>
    private static async Task<JsonElement> AskAsync(Given given, HttpMethod method, string path, object? body = null)
    {
        if (TunnelRegistration.Token(given.Text("--token"), given.Text("--token-file")) is not { Length: > 0 } token) throw new ArgumentException("sign in first: give --token or --token-file");
        var (origin, url) = ServerClient.AddressOf(given.Needed("--server"));
        using var http = ServerClient.Http(given.Text("--ca"));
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
