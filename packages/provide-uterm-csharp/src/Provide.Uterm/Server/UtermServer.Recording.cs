//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.CompilerServices;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Recording;

namespace Provide.Uterm.Server;

/// <summary>
/// Thin session recording HTTP surface — parity with Python routes/sessions.py
/// and Go server/server_recording.go: annotate + meta / entries / download.
/// </summary>
public sealed partial class UtermServer
{
    private static readonly HashSet<string> ValidSeverities = new(StringComparer.Ordinal)
    {
        "info", "warning", "high", "critical",
    };

    private async Task<IResult> HandleAnnotateSession(HttpContext ctx, string sessionId)
    {
        if (!SessionPathId(sessionId)) return DetailError(422, "invalid session_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownSession(p, sessionId, out var def)) return UnknownSession(sessionId);

        if (!_deps.Authz.CanMutateSession(p, def, "session.control.update"))
        {
            return DetailError(403, "insufficient privileges");
        }

        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        var label = Str(body, "label").Trim();
        if (string.IsNullOrEmpty(label))
        {
            return Missing("label");
        }

        var severity = Str(body, "severity", "info");
        if (string.IsNullOrEmpty(severity)) severity = "info";
        if (!ValidSeverities.Contains(severity))
        {
            return DetailError(400, "invalid severity: " + severity);
        }

        var description = Str(body, "description");
        var annotationData = new Dictionary<string, object?>
        {
            ["label"] = label,
            ["description"] = description,
            ["severity"] = severity,
            ["source"] = "agent",
            ["principal"] = p.SubjectId,
        };

        var (ts, seq, stored) = await RecordAnnotationAsync(sessionId, annotationData).ConfigureAwait(false);
        Audit(ctx, "session.annotate", p, sessionId, def.TenantId, stored);
        return Results.Json(new { ts, seq }, JsonOpts);
    }

    /// <summary>
    /// Write one operator annotation to a session: the hub's event ring (what a
    /// watcher sees live) and, while the session is recorded, its recording. Only
    /// the annotate route comes through here; what the rules find is recorded by
    /// <see cref="SessionRecorder"/> and never enters the ring. Answers with what the
    /// ring holds, which hides what a description gives away.
    /// </summary>
    private async Task<(double Ts, int Seq, Dictionary<string, object?> Stored)> RecordAnnotationAsync(
        string sessionId, Dictionary<string, object?> annotationData)
    {
        var ts = _clock.Wall();
        var evt = _deps.Hub.AppendEventData(sessionId, "annotation", annotationData);
        // The router stamps seq as an int (0 for a session with no worker state).
        var seq = evt.TryGetValue("seq", out var seqObj) && seqObj is int si ? si : 0;

        if (evt.TryGetValue("ts", out var tsObj) && tsObj is double td)
        {
            ts = td;
        }

        if (IsRecorded(sessionId))
        {
            await AppendSessionRecordingAsync(sessionId,
            [
                SessionRecorder.RecordingEntry(
                    _clock, sessionId, "annotation", SessionRecorder.RecordingPayload(annotationData, RecordingRedactor)),
            ]).ConfigureAwait(false);
        }

        return (ts, seq, (Dictionary<string, object?>)evt["data"]!);
    }

    /// <summary>
    /// What everything recorded passes: the default rules, or nothing with
    /// <c>recording.redact_sensitive</c> off.
    /// </summary>
    private Redaction.Redactor? RecordingRedactor =>
        _deps.Config.Recording.RedactSensitive
            ? (_recordingRedactor ??= new Redaction.StreamRedactor(Redaction.RedactionDefaults.DefaultRules())).Redact
            : null;

    /// <summary>Built on first use; it holds no state, so a racing second build is harmless.</summary>
    private Redaction.StreamRedactor? _recordingRedactor;

    private bool IsRecorded(string sessionId) =>
        _deps.Registry.TryGetStatus(sessionId, out var status) && status.RecordingEnabled;

    // Annotation carry and deduplication belong to a single accepted connection.
    private readonly ConditionalWeakTable<IWorkerWs, SessionRecorder> _externalRecorders = new();

    private async Task RecordExternalAsync(string id, IWorkerWs worker, string type, Dictionary<string, object?> frame)
    {
        if (!StillHolds(id, null, out var owner) || owner.ConnectorType != "external" || !IsRecorded(id)) return;
        var recorder = _externalRecorders.GetValue(worker, _ => new SessionRecorder(
            id, _clock, () => IsRecorded(id), _deps.Config.Recording.ControlChannelMode == "wire", RecordingRedactor,
            new SessionAnnotator(_annotationDetector,
                () => _deps.Registry.TryGetStatus(id, out var status) && status.RecordingEnabled
                    ? status.RecordingGeneration : null),
            entries => RecordSessionAsync(id, entries, owner)));
        List<Event> events = [];
        if (type == "term")
        {
            events.Add(SessionRecorder.RecordingEntry(_clock, id, "term", SessionRecorder.RecordingPayload(frame, RecordingRedactor)));
        }
        // The ANSI repaint is a second rendering of the screen, for the live client only.
        if (frame.ContainsKey("ansi_repaint"))
        {
            frame = new(frame);
            frame.Remove("ansi_repaint");
        }
        recorder.Sent(type, frame, events);
        await recorder.WriteAsync(events).ConfigureAwait(false);
    }

    /// <summary>
    /// Write what a hosted session's recorder made. A store that fails costs the
    /// recording those entries and not the session its terminal.
    /// </summary>
    private async Task RecordSessionAsync(string sessionId, IReadOnlyList<Event> entries, SessionDefinition? owner = null)
    {
        try
        {
            await AppendSessionRecordingAsync(sessionId, entries, owner).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            RecordingLog.Error("session_recording_failed", new Dictionary<string, object?>
            {
                ["entries"] = entries.Count,
                ["error"] = error.GetType().Name,
            });
        }
    }

    private async Task<IResult> HandleRecordingMeta(HttpContext ctx, string sessionId)
    {
        var gate = await RecordingGate(ctx, sessionId).ConfigureAwait(false);
        if (gate is not null) return gate;

        var meta = await _recording.RecordingMetaAsync(sessionId).ConfigureAwait(false);
        return Results.Json(new Dictionary<string, object?>
        {
            ["session_id"] = meta.SessionId,
            ["exists"] = meta.Exists,
            ["size_bytes"] = meta.SizeBytes,
            ["path"] = string.IsNullOrEmpty(meta.Path) ? null : meta.Path,
            ["enabled"] = IsRecorded(sessionId),
        }, JsonOpts);
    }

    private async Task<IResult> HandleRecordingEntries(HttpContext ctx, string sessionId)
    {
        var (limit, badLimit) = QueryWithin(ctx, "limit", 200, 1, 500);
        var (offset, badOffset) = QueryWithin(ctx, "offset", 0, 0);
        var (eventFilter, badEvent) = QueryText(ctx, "event", max: 100);
        if ((badLimit ?? badOffset ?? badEvent) is { } refusal) return refusal;
        var gate = await RecordingGate(ctx, sessionId).ConfigureAwait(false);
        if (gate is not null) return gate;

        var entries = await _recording.GetEntriesAsync(sessionId, new Query
        {
            Limit = limit,
            Offset = ctx.Request.Query.ContainsKey("offset") ? offset : null,
            Event = eventFilter ?? "",
        }).ConfigureAwait(false);

        return Results.Json(entries, JsonOpts);
    }

    private async Task<IResult> HandleRecordingDownload(HttpContext ctx, string sessionId)
    {
        var gate = await RecordingGate(ctx, sessionId).ConfigureAwait(false);
        if (gate is not null) return gate;

        var path = await _recording.GetPathAsync(sessionId).ConfigureAwait(false);
        if (string.IsNullOrEmpty(path) || !File.Exists(path))
        {
            return DetailError(404, "recording not available");
        }

        if (!RecordingPathAllowed(path, _deps.Config.Recording.Directory))
        {
            return DetailError(404, "recording not available");
        }

        var name = Path.GetFileName(path);
        return Results.File(path, contentType: "application/json", fileDownloadName: name);
    }

    /// <summary>Returns null when authorized; otherwise an error <see cref="IResult"/>.</summary>
    private async Task<IResult?> RecordingGate(HttpContext ctx, string sessionId)
    {
        if (!SessionPathId(sessionId))
        {
            return DetailError(422, "invalid session_id");
        }

        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownSession(p, sessionId, out var def)) return UnknownSession(sessionId);

        if (!_deps.Authz.CanReadRecording(p, def))
        {
            return DetailError(403, "insufficient privileges");
        }

        return null;
    }

    /// <summary>
    /// Path confinement: resolved path must live under the configured recording directory
    /// (Python path.resolve().is_relative_to / Go recordingPathAllowed).
    /// </summary>
    internal static bool RecordingPathAllowed(string path, string directory)
    {
        if (string.IsNullOrWhiteSpace(directory)) return false;
        try
        {
            var absPath = Path.GetFullPath(path);
            var absDir = Path.GetFullPath(directory);
            if (!absDir.EndsWith(Path.DirectorySeparatorChar) && !absDir.EndsWith(Path.AltDirectorySeparatorChar))
            {
                absDir += Path.DirectorySeparatorChar;
            }

            return absPath.StartsWith(absDir, StringComparison.OrdinalIgnoreCase)
                   || string.Equals(
                       Path.GetFullPath(path),
                       Path.GetFullPath(directory).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                       StringComparison.OrdinalIgnoreCase);
        }
        catch
        {
            return false;
        }
    }
}
