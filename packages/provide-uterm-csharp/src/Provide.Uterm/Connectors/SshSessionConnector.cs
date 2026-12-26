//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using System.Net;
using System.Text;
using Provide.Uterm.Defaults;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Connectors;

/// <summary>
/// The type <c>ssh</c>: a shell on another host. It signs in with what the session's
/// configuration holds and nothing of the server's own, and that never names a file with a
/// key: the server would read it, with its own rights, for whoever wrote the configuration.
/// </summary>
internal sealed class SshSessionConnector : UpstreamConnector
{
    private static readonly string[] Keys =
    [
        "host", "port", "encoding", "username", "password", "client_keys", "client_key_path", "client_key", "client_key_data", "known_hosts", "insecure_no_host_check",
    ];

    private readonly Decoder? _decoder;
    private readonly string _host;
    private readonly int _port;
    private readonly string _user;

    internal SshSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log, IUpstreamWire? wire = null)
        : this(sessionId, displayName, config, log, PlaceIn(sessionId, config), wire)
    {
    }

    private SshSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log,
        (string Host, int Port, SshOptions Options) place, IUpstreamWire? wire)
        : base("ssh", sessionId, displayName, config, blocksPrivate => wire ?? new SshWire(place.Host, place.Port, place.Options, blocksPrivate), log)
    {
        (_host, _port, Options) = place;
        _decoder = config.GetValueOrDefault("encoding", "utf-8") switch
        {
            "utf-8" => Encoding.UTF8.GetDecoder(),
            "cp437" => null,
            _ => throw new ArgumentException("ssh connector_config.encoding must be 'utf-8' or 'cp437'"),
        };
        _user = Options.User;
        Announce($"Connected to {Upstream}");
        if (Options.InsecureSkipHostKeyVerify)
        {
            log($"ssh_connector_no_known_hosts session_id={sessionId} host={_host}: host key verification is disabled; set known_hosts in connector_config to enable it");
        }
    }

    /// <summary>How it signs in, and whom it trusts.</summary>
    internal SshOptions Options { get; }

    private protected override string Upstream => $"ssh://{_user}@{_host}:{_port}";

    private protected override string Label => "SSH";

    private protected override string PromptId => "ssh_stream";

    private protected override IEnumerable<string> Whereabouts => [$"host: {_host}", $"port: {_port}", $"user: {_user}"];

    private static (string Host, int Port, SshOptions Options) PlaceIn(string sessionId, IReadOnlyDictionary<string, object?> config)
    {
        ConnectorConfig.RefuseUnknown(config, [.. Keys, .. CommonKeys], "unknown ssh connector_config keys: ");
        var keys = ClientKeys(config);
        var host = ConnectorConfig.Text(config, "host", TerminalDefaults.TelnetHost);
        var options = new SshOptions
        {
            User = ConnectorConfig.Text(config, "username", "guest"),
            Password = config.GetValueOrDefault("password") is null ? null : ConnectorConfig.Text(config, "password", ""),
            Keys = keys,
            KnownHostsFiles = config.GetValueOrDefault("known_hosts") is null ? [] : [ConnectorConfig.Text(config, "known_hosts", "")],
        };
        var port = ConnectorConfig.Whole(config, "port", TerminalDefaults.SshRemotePort);
        // Only a plain yes will do for this one; a file that is named counts all the same.
        options.InsecureSkipHostKeyVerify = options.KnownHostsFiles.Count == 0 && config.GetValueOrDefault("insecure_no_host_check") is true;
        return options.InsecureSkipHostKeyVerify || options.KnownHostsFiles.Count > 0
            ? (host, port, options)
            : throw new ArgumentException(
                $"ssh_connector requires known_hosts for session {PyText.PyRepr(sessionId)} connecting to {host}; "
                + "set connector_config.known_hosts to a known_hosts file path, "
                + "or set insecure_no_host_check=true to disable host key verification");
    }

    private static List<SshKeyAuth> ClientKeys(IReadOnlyDictionary<string, object?> config)
    {
        if (config.GetValueOrDefault("client_key_path") is not null) throw new ArgumentException("ssh connector_config.client_key_path is not supported");
        var named = config.GetValueOrDefault("client_keys");
        IEnumerable<(string Name, object? Value)> values = named is IEnumerable many and not string
            ? many.Cast<object?>().Select(value => ("client_keys", value))
            : [("client_keys", named)];
        values = values.Concat([("client_key", config.GetValueOrDefault("client_key")), ("client_key_data", config.GetValueOrDefault("client_key_data"))]);
        return [.. values.Where(one => one.Value is not null).Select(one => ClientKey(one.Name, one.Value!))];
    }

    private static SshKeyAuth ClientKey(string name, object value)
    {
        try
        {
            if (value is string written)
            {
                var key = new SshKeyAuth { PrivateKeyPem = Encoding.UTF8.GetBytes(written) };
                SshTransport.PrivateKey(key).Dispose();
                return key;
            }
        }
        catch (Exception)
        {
            // Why is not said: that would be about the key.
        }

        throw new ArgumentException($"ssh connector_config.{name} must be private key material");
    }

    private protected override byte[] Encode(string typed) => _decoder is null ? Cp437.Encode(typed) : Utf8.GetBytes(typed);

    private protected override (string? Text, int Size) Decode(UpstreamData? data)
    {
        var bytes = data is { IsText: true } ? Encode(Utf8.GetString(data.Bytes)) : data?.Bytes ?? [];
        if (_decoder is null) return (bytes.Length == 0 ? null : Cp437.Decode(bytes), bytes.Length);
        var flush = data is null;
        var chars = new char[_decoder.GetCharCount(bytes, flush)];
        var count = _decoder.GetChars(bytes, chars, flush);
        return (count == 0 ? null : new string(chars, 0, count), bytes.Length);
    }
}

/// <summary>A shell on a host that a session may go to.</summary>
internal sealed class SshWire(string host, int port, SshOptions options, bool blocksPrivate) : IUpstreamWire
{
    private const int MostAtOnce = 4096;
    private const string Term = "ansi";

    private readonly SshTransport _transport = new();

    public IPAddress? Peer => _transport.Peer;

    public async Task ConnectAsync(CancellationToken ct) => await _transport.ConnectAsync(
        host,
        port,
        new ConnectOptions
        {
            Addresses = await EgressGuard.AssertConnectorTargetAllowedAsync(host, blocksPrivate, ct).ConfigureAwait(false),
            Term = Term,
            Ssh = options,
        },
        ct).ConfigureAwait(false);

    public async Task<UpstreamData?> ReceiveAsync(CancellationToken ct) =>
        new(await _transport.ReceiveAsync(MostAtOnce, Timeout.InfiniteTimeSpan, ct).ConfigureAwait(false));

    public Task SendAsync(byte[] data, CancellationToken ct) => _transport.SendAsync(data, ct);

    public Task DisconnectAsync() => _transport.DisconnectAsync();
}
