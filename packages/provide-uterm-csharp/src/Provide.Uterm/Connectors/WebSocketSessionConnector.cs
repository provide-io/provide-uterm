//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using Provide.Uterm.Bridge;
using Provide.Uterm.Defaults;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Connectors;

/// <summary>
/// The type <c>websocket</c>: a terminal behind another server's WebSocket. Text is shown as
/// it is, and bytes are of code page 437.
/// </summary>
internal sealed class WebSocketSessionConnector : UpstreamConnector
{
    private readonly string _shown;

    internal WebSocketSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log, IUpstreamWire? wire = null)
        : this(sessionId, displayName, config, log, PlaceIn(config), wire)
    {
    }

    private WebSocketSessionConnector(
        string sessionId, string displayName, IReadOnlyDictionary<string, object?> config, Action<string> log,
        (string Url, string Host) place, IUpstreamWire? wire)
        : base("websocket", sessionId, displayName, config, blocksPrivate => wire ?? new WebSocketWire(place.Url, place.Host, blocksPrivate), log)
    {
        // An address like this may hold what signs in there.
        _shown = ConnectorSecrets.DisplayUrl(place.Url);
        Announce($"Connecting to {_shown}");
    }

    private protected override string Upstream => _shown;

    private protected override string Label => "WebSocket";

    private protected override string PromptId => "ws_stream";

    private protected override IEnumerable<string> Whereabouts => [$"url: {_shown}"];

    private protected override string Farewell => "WebSocket connection closed.";

    private static (string Url, string Host) PlaceIn(IReadOnlyDictionary<string, object?> config)
    {
        ConnectorConfig.RefuseUnknown(config, ["url", .. CommonKeys], "unknown websocket connector_config keys: ");
        var host = SessionTarget.HostOfWebSocket(config.GetValueOrDefault("url"));
        return (PyValue.Text(config["url"]), host);
    }

    private protected override byte[] Encode(string typed) => Utf8.GetBytes(typed);
}

/// <summary>A WebSocket to an address that a session may go to.</summary>
internal sealed class WebSocketWire(string url, string host, bool blocksPrivate) : IUpstreamWire
{
    private readonly WebSocketTransport _transport = new();

    public IPAddress? Peer => _transport.Peer;

    public async Task ConnectAsync(CancellationToken ct)
    {
        var options = new ConnectOptions
        {
            Addresses = await EgressGuard.AssertConnectorTargetAllowedAsync(host, blocksPrivate, ct).ConfigureAwait(false),
            Timeout = TimeSpan.FromSeconds(TerminalDefaults.WsOpenTimeout),
            Ws = new WsOptions { Url = url },
        };
        await _transport.ConnectAsync(host, 0, options, ct).ConfigureAwait(false);
    }

    public async Task<UpstreamData?> ReceiveAsync(CancellationToken ct) =>
        await _transport.ReceiveMessageAsync(Timeout.InfiniteTimeSpan, ct).ConfigureAwait(false) is { } message
            ? new(message.Data, message.IsText)
            : null;

    public Task SendAsync(byte[] data, CancellationToken ct) => _transport.SendAsync(data, ct);

    public Task DisconnectAsync() => _transport.DisconnectAsync();
}
