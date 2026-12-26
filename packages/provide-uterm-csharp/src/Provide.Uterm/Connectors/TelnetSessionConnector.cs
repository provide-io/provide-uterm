//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Defaults;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Connectors;

/// <summary>The type <c>telnet</c>: a session on another server, such as a BBS, which speaks code page 437.</summary>
internal sealed class TelnetSessionConnector : UpstreamConnector
{
    private readonly string _host;
    private readonly int _port;

    internal TelnetSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log, IUpstreamWire? wire = null)
        : this(sessionId, displayName, config, log, PlaceIn(config), wire)
    {
    }

    private TelnetSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log,
        (string Host, int Port) place, IUpstreamWire? wire)
        : base("telnet", sessionId, displayName, config, blocksPrivate => wire ?? new TelnetWire(place.Host, place.Port, blocksPrivate), log)
    {
        (_host, _port) = place;
        Announce($"Connected to {Upstream}");
    }

    private protected override string Upstream => $"telnet://{_host}:{_port}";

    private protected override string Label => "telnet";

    private protected override string PromptId => "telnet_stream";

    private protected override IEnumerable<string> Whereabouts => [$"host: {_host}", $"port: {_port}"];

    private static (string Host, int Port) PlaceIn(IReadOnlyDictionary<string, object?> config)
    {
        ConnectorConfig.RefuseUnknown(config, ["host", "port", .. CommonKeys], "unknown telnet connector_config keys: ");
        return (
            ConnectorConfig.Text(config, "host", TerminalDefaults.TelnetHost),
            ConnectorConfig.Whole(config, "port", TerminalDefaults.TelnetRemotePort));
    }

    private protected override byte[] Encode(string typed) => Cp437.Encode(typed);
}

/// <summary>A telnet connection to an address that a session may go to.</summary>
internal sealed class TelnetWire(string host, int port, bool blocksPrivate) : IUpstreamWire
{
    private const int MostAtOnce = 4096;

    private readonly TelnetTransport _transport = new();

    public IPAddress? Peer => _transport.Peer;

    public async Task ConnectAsync(CancellationToken ct) => await _transport.ConnectAsync(
        host,
        port,
        new ConnectOptions { Addresses = await EgressGuard.AssertConnectorTargetAllowedAsync(host, blocksPrivate, ct).ConfigureAwait(false) },
        ct).ConfigureAwait(false);

    public async Task<UpstreamData?> ReceiveAsync(CancellationToken ct) =>
        new(await _transport.ReceiveAsync(MostAtOnce, Timeout.InfiniteTimeSpan, ct).ConfigureAwait(false));

    public Task SendAsync(byte[] data, CancellationToken ct) => _transport.SendAsync(data, ct);

    public Task DisconnectAsync() => _transport.DisconnectAsync();
}
