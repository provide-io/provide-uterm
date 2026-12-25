//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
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
        if (!SafeId.IsMatch(sessionId)) return DetailError(422, "invalid session_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Registry.TryGetDefinition(sessionId, out var def))
        {
            return DetailError(404, "unknown session: " + sessionId);
        }

        if (!_deps.Authz.CanMutateSession(p, def, "session.control.update"))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        var label = Str(body, "label").Trim();
        if (string.IsNullOrEmpty(label))
        {
            return DetailError(400, "label is required");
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
        Audit(ctx, "session.annotate", p, sessionId, stored);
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

    /// <summary>
    /// Write what a hosted session's recorder made. A store that fails costs the
    /// recording those entries and not the session its terminal.
    /// </summary>
    private async Task RecordSessionAsync(string sessionId, IReadOnlyList<Event> entries)
    {
        try
        {
            await AppendSessionRecordingAsync(sessionId, entries).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            RecordingLog.Error("session_recording_failed", new Dictionary<string, object?>
            {
                ["session_id"] = sessionId,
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
        return Results.Json(new
        {
            session_id = meta.SessionId,
            exists = meta.Exists,
            size_bytes = meta.SizeBytes,
            path = string.IsNullOrEmpty(meta.Path) ? null : meta.Path,
        }, JsonOpts);
    }

    private async Task<IResult> HandleRecordingEntries(HttpContext ctx, string sessionId)
    {
        var gate = await RecordingGate(ctx, sessionId).ConfigureAwait(false);
        if (gate is not null) return gate;

        var limit = 200;
        if (int.TryParse(ctx.Request.Query["limit"], out var lim))
        {
            // Match Go queryInt clamp 1..500 (default 200); Python FastAPI rejects 0.
            if (lim < 1 || lim > 500)
            {
                return DetailError(422, "limit must be between 1 and 500");
            }

            limit = lim;
        }

        int? offset = null;
        if (ctx.Request.Query.ContainsKey("offset"))
        {
            if (!int.TryParse(ctx.Request.Query["offset"], out var off) || off < 0)
            {
                return DetailError(422, "offset must be a non-negative integer");
            }

            offset = off;
        }

        var eventFilter = ctx.Request.Query["event"].ToString();
        var entries = await _recording.GetEntriesAsync(sessionId, new Query
        {
            Limit = limit,
            Offset = offset,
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
        if (!SafeId.IsMatch(sessionId))
        {
            return DetailError(422, "invalid session_id");
        }

        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Registry.TryGetDefinition(sessionId, out var def))
        {
            return DetailError(404, "unknown session: " + sessionId);
        }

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
