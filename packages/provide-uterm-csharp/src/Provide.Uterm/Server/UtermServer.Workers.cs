//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using Provide.Uterm.Connectors;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Bringing a session up and taking it down: its connector, and the worker that
/// connector is presented to the hub as.
///
/// How a session runs is <see cref="HostedSession"/>'s; here is which connector it gets, and
/// what of the server it is given.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>The sessions that run here, or have run and ended by themselves.</summary>
    private readonly ConcurrentDictionary<string, HostedSession> _hosted = new(StringComparer.Ordinal);

    /// <summary>
    /// The detector every session's annotator shares. It holds no state; the
    /// chunk-bridging streams are per session and per direction.
    /// </summary>
    private readonly Annotation.PatternDetector _annotationDetector = new();

    /// <summary>
    /// Bring a session up, unless it runs already, and return its status. One that connects
    /// to something is still <c>starting</c> then.
    /// </summary>
    private async Task<SessionStatus?> ActivateSessionAsync(
        string sessionId, SessionDefinition def, CancellationToken cancellationToken = default)
    {
        using var span = Provide.Telemetry.Tracing.GetTracer("provide.uterm.server").StartSpan("ActivateSession");
        span.SetAttribute("connector_type", def.ConnectorType);

        if (def.ConnectorType == "external")
            return _deps.Registry.TryGetStatus(sessionId, out var external) ? external : null;

        var made = HostedSessionFor(sessionId, def);
        var stands = _hosted.AddOrUpdate(sessionId, made, (_, before) => before.IsRunning ? before : made);
        if (stands == made) made.Start();
        // Awaited, not spawned: whoever is answered finds the session there.
        if (!SessionDefinition.ConnectsElsewhere(def.ConnectorType)) await stands.Settled.WaitAsync(cancellationToken).ConfigureAwait(false);
        return _deps.Registry.TryGetStatus(sessionId, out var status) ? status : null;
    }

    private HostedSession HostedSessionFor(string sessionId, SessionDefinition def) => new(
        () => ConnectorFor(sessionId, def),
        (connector, isNew) => PresentAsWorker(sessionId, def, connector, isNew),
        () => _deps.Registry.TryGetDefinition(sessionId, out var now) ? now.InputMode : def.InputMode,
        change => _deps.Registry.Report(sessionId, change),
        _clock,
        Hub.OutputRedaction.WithoutSecrets,
        line => _deps.Hub.Log("warning", $"{line} session_id={sessionId}"));

    // The server owns the socket permissions, including on a session patch.
    private Dictionary<string, object?> CaptureSettings(IReadOnlyDictionary<string, object?> settings) =>
        new(settings) { ["socket_mode"] = _deps.Config.Pam.CaptureSocketMode };

    /// <summary>
    /// The connector that a session of this kind runs. Only pty starts a local program.
    /// </summary>
    /// <exception cref="ArgumentException">Its configuration is none.</exception>
    private IHostedConnector ConnectorFor(string sessionId, SessionDefinition def)
    {
        var name = string.IsNullOrEmpty(def.DisplayName) ? sessionId : def.DisplayName;
        var config = new Dictionary<string, object?>(def.ConnectorConfig) { ["input_mode"] = def.InputMode };
        if (SessionDefinition.ConnectsElsewhere(def.ConnectorType))
        {
            // A session may ask for the block; it cannot lift the server's.
            config["block_private_connector_targets"] = _deps.Config.Security.BlockPrivateConnectorTargets
                || ConnectorConfig.IsSet(def.ConnectorConfig, "block_private_connector_targets");
        }

        Action<string> log = line => _deps.Hub.Log("warning", line);
        return def.ConnectorType switch
        {
            "pty" => new Pty.PtyConnector(config),
            "pty_capture" => new Pty.CaptureConnector(sessionId, CaptureSettings(config), _captureState),
            "shell" => new ReferenceShellConnector(sessionId, name, config),
            "ushell" => new Shell.UshellConnector(
                sessionId, new Shell.UshellConnectorConfig { DisplayName = name, InputMode = def.InputMode, HttpClient = _ushellWeb }),
            "ssh" => new SshSessionConnector(sessionId, name, config, log),
            "telnet" => new TelnetSessionConnector(sessionId, name, config, log),
            "websocket" => new WebSocketSessionConnector(sessionId, name, config, log),
            _ => throw new NotSupportedException($"unsupported connector_type: '{def.ConnectorType}'"),
        };
    }

    /// <summary>
    /// The worker that a connector is to the hub. That one began, and was not only presented
    /// again, goes among the session's events.
    /// </summary>
    private LocalWorkerLink PresentAsWorker(
        string sessionId, SessionDefinition def, IHostedConnector connector, bool isNew)
    {
        // The state this creates carries the session's own input mode: a fresh one says
        // "hijack", which an unknown worker is assumed to be. A worker already registered here
        // keeps the mode it reported.
        _deps.Hub.Registry.SetDefault(sessionId, new Hub.WorkerTermState { InputMode = def.InputMode });
        if (isNew)
        {
            _deps.Hub.AppendEventData(sessionId, "session_started", new Dictionary<string, object?>
            {
                ["connector_type"] = def.ConnectorType,
                ["display_name"] = def.DisplayName,
                ["shell"] = !SessionDefinition.ConnectsElsewhere(def.ConnectorType),
                ["live"] = true,
            });
        }

        var annotator = new SessionAnnotator(
            _annotationDetector,
            () => _deps.Registry.TryGetStatus(sessionId, out var status) && status.RecordingEnabled
                ? status.RecordingGeneration
                : null);
        var recorder = new SessionRecorder(
            sessionId,
            _clock,
            () => IsRecorded(sessionId),
            _deps.Config.Recording.ControlChannelMode == "wire",
            RecordingRedactor,
            annotator,
            entries => RecordSessionAsync(sessionId, entries));
        return new LocalWorkerLink(_deps.Hub, sessionId, connector, recorder);
    }

    /// <summary>
    /// Take a session's connector away: the worker leaves the hub and the
    /// connector stops. Called wherever the session stops, because a stopped
    /// session that still presented a worker could be leased — and would report
    /// itself connected, the hub having a live worker for it.
    /// </summary>
    private async Task StopHostedAsync(string sessionId)
    {
        if (_hosted.TryRemove(sessionId, out var session)) await session.StopAsync().ConfigureAwait(false);
    }

    /// <summary>
    /// Say that a worker came or went for a session. One that runs here, or did until another
    /// worker took it over, says itself how it is.
    /// </summary>
    private void MarkWorker(string workerId, bool isOnline)
    {
        if (_deps.Registry is InMemorySessionRegistry memory && !_hosted.ContainsKey(workerId)) memory.MarkWorker(workerId, isOnline, false);
    }
}
