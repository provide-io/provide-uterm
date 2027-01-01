//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Frames;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Creating a session and changing one: which fields each takes, and what a value
/// must be. Python's <c>SessionRegistry.create_session</c> and <c>update_session</c>,
/// whose refusals these are.
/// </summary>
public sealed partial class UtermServer
{
    private static IResult? ConnectorTypeRefusal(string type) => SessionDefinition.ConnectorTypes.Contains(type)
        ? null
        : DetailError(422, $"connector_type must be one of [{string.Join(", ", SessionDefinition.ConnectorTypes.Select(PyText.PyRepr))}], got: {PyText.PyRepr(type)}");

    /// <summary>Asked wherever a session or a profile is made or changed, before what it says is looked at.</summary>
    private IResult? HostProgramRefusal(ServerAuth.Principal p, string connectorType) => _deps.Authz.MayConfigureConnector(p, connectorType)
        ? null
        : DetailError(403, "only an admin of the server may run programs on it");

    /// <summary>A field as Python's <c>str()</c> has it.</summary>
    private static string PyStr(Dictionary<string, JsonElement> body, string key, string absent) =>
        !body.TryGetValue(key, out var value) ? absent : value.ValueKind == JsonValueKind.Null ? "None" : Str(body, key);

    private static IResult? InputModeRefusal(string mode) => mode is InputModes.Open or InputModes.Hijack
        ? null : DetailError(422, $"input_mode must be 'open' or 'hijack', got: {PyText.PyRepr(mode)}");

    /// <summary>The refusal of a session that is to connect to where none may go, or null.</summary>
    private async Task<IResult?> TargetRefusalAsync(HttpContext ctx, string type, IReadOnlyDictionary<string, object?> config) =>
        await SessionTarget.RefusalAsync(type, config, _deps.Config.Security.BlockPrivateConnectorTargets, ctx.RequestAborted).ConfigureAwait(false) is { } problem
            ? DetailError(422, problem)
            : null;

    private async Task<IResult> HandleCreateSession(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.CanCreateSession(p)) return DetailError(403, "insufficient privileges");
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (!_deps.Authz.CanUseConnector(p, Str(body, "connector_type"))) return DetailError(403, "insufficient privileges");
        if (HostProgramRefusal(p, Str(body, "connector_type")) is { } noProgram) return noProgram;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        var owner = body.TryGetValue("owner", out var named) && named.ValueKind != JsonValueKind.Null ? Str(body, "owner") : null;
        if (!_deps.Authz.IsAdmin(p))
        {
            if (owner is not null && owner != p.SubjectId) return DetailError(403, "owner must match authenticated subject");
            owner = p.SubjectId;
        }

        if (!body.TryGetValue("session_id", out var given) || given.ValueKind == JsonValueKind.Null)
        {
            return DetailError(422, "session_id is required");
        }

        var id = Str(body, "session_id");
        if (SessionIdError(id) is { } unusable) return DetailError(422, $"{unusable}, got: {PyText.PyRepr(id)}");
        var type = PyStr(body, "connector_type", "shell");
        if (type != "external" && ConnectorTypeRefusal(type) is { } unknown) return unknown;
        if (SessionFieldRefusal(body) is { } wrongType) return wrongType;
        var mode = PyStr(body, "input_mode", InputModes.Open);
        if (InputModeRefusal(mode) is { } badMode) return badMode;
        var visibility = PyStr(body, "visibility", _deps.Config.Security.DefaultSessionVisibility);
        if (!SessionDefinition.Visibilities.Contains(visibility))
        {
            return DetailError(422, $"visibility must be 'public', 'operator', or 'private', got: {PyText.PyRepr(visibility)}");
        }

        foreach (var key in new[] { "presence", "keystroke_replay_confirm" })
            if (body.TryGetValue(key, out var value) && value.ValueKind is not (JsonValueKind.True or JsonValueKind.False))
                return DetailError(422, $"{key} must be a boolean");
        var idle = 30L;
        if (body.TryGetValue("auto_transfer_idle_s", out var seconds)
            && (seconds.ValueKind != JsonValueKind.Number || !seconds.TryGetInt64(out idle) || idle < 0))
            return DetailError(422, "auto_transfer_idle_s must be a non-negative integer");
        var queue = PyStr(body, "keystroke_queue", "display");
        if (queue is not ("display" or "replay")) return DetailError(422, "keystroke_queue must be 'display' or 'replay'");

        var def = new SessionDefinition
        {
            SessionId = id,
            DisplayName = PyStr(body, "display_name", id),
            ConnectorType = type,
            ConnectorConfig = body.TryGetValue("connector_config", out var config) ? ConfigOf(config) : [],
            InputMode = mode,
            AutoStart = Truthy(body, "auto_start") ?? false,
            Tags = body.TryGetValue("tags", out var tags) ? StringList(tags) : [],
            RecordingEnabled = Truthy(body, "recording_enabled"),
            Owner = owner,
            TenantId = p.TenantId,
            Visibility = visibility,
            Presence = Truthy(body, "presence") ?? false,
            AutoTransferIdleS = idle,
            KeystrokeQueue = queue,
            KeystrokeReplayConfirm = Truthy(body, "keystroke_replay_confirm") ?? true,
            Ephemeral = Truthy(body, "ephemeral") ?? false,
        };

        if (def.NormalizeExternal() is { } invalid) return DetailError(422, invalid);
        if (await TargetRefusalAsync(ctx, def.ConnectorType, def.ConnectorConfig).ConfigureAwait(false) is { } elsewhere) return elsewhere;

        // A live id is the live session's: creating over it would hand its
        // recording (and the session) to a new owner.
        if (await ReserveForCreateAsync(id).ConfigureAwait(false) is { } conflict) return DetailError(409, conflict);
        try
        {
            // A recording left under the id is not this new session's. The
            // id is reserved, so nothing else can create it meanwhile.
            await RetireSessionRecordingAsync(id).ConfigureAwait(false);
            if (InsertNewSession(def) is { } full) return DetailError(409, full);
        }
        finally
        {
            ReleaseId(id);
        }

        Audit(ctx, "session.create", p, id, p.TenantId);
        if (def.AutoStart) await ActivateSessionAsync(id, def, ctx.RequestAborted).ConfigureAwait(false);
        return StatusOrNotFound(id, _deps.Registry.TryGetStatus(id, out var status) ? status : null);
    }

    /// <summary>What Python's <c>bool()</c> makes of a field, or null for one that is absent or null.</summary>
    private static bool? Truthy(Dictionary<string, JsonElement> body, string key) =>
        body.TryGetValue(key, out var value) && value.ValueKind != JsonValueKind.Null ? !IsFalsy(value) : null;

    private static Dictionary<string, object?> ConfigOf(JsonElement config) =>
        Fields(config).ToDictionary(field => field.Key, field => ConfigValue(field.Value), StringComparer.Ordinal);

    private async Task<IResult> HandlePatchSession(HttpContext ctx, string sessionId)
    {
        var (p, session, refusal) = await TryGatedSession(ctx, sessionId, "session.control.update").ConfigureAwait(false);
        if (refusal is not null) return refusal;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (body.ContainsKey("connector_config") && HostProgramRefusal(p!, session!.ConnectorType) is { } noProgram) return noProgram;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        if (body.ContainsKey("owner") && !_deps.Authz.IsAdmin(p!))
        {
            return DetailError(403, "admin privileges required to reassign owner");
        }

        if (SessionFieldRefusal(body) is { } wrongType) return wrongType;
        var changes = new List<Action<SessionDefinition>>();
        Dictionary<string, object?>? replacement = null;
        if (body.TryGetValue("connector_config", out var given))
        {
            try { replacement = (Dictionary<string, object?>)FrameCodec.JsonToObject(given)!; }
            catch (ArgumentException) { return DetailError(422, "connector_config contains duplicate keys"); }
            changes.Add(def => def.ConnectorConfig = replacement);
        }

        if (FirstProblem(sessionId, body, changes) is { } problem) return DetailError(422, problem);
        if (changes.Count == 0)
            return StatusOrNotFound(sessionId, _deps.Registry.TryGetStatus(sessionId, out var current) ? current : null);

        // Validate the same effective target that will be committed.
        var target = replacement ?? session!.ConnectorConfig;
        if (session!.ConnectorType == "external")
        {
            if (target.Count > 0) return DetailError(422, SessionDefinition.ExternalConfigError);
            changes.Add(def => def.NormalizeExternal());
        }
        if (await TargetRefusalAsync(ctx, session!.ConnectorType, target).ConfigureAwait(false) is { } elsewhere) return elsewhere;
        var capture = replacement is not null && _hosted.TryGetValue(sessionId, out var hosted) ? hosted.Capture : null;
        if (capture is not null)
        {
            try { capture.ValidateChange(CaptureSettings(target)); }
            catch (ArgumentException invalid) { return DetailError(422, invalid.Message); }
        }

        var st = body.TryGetValue("input_mode", out var mode)
            ? await ChangeModeAsync(sessionId, session.ConnectorType == "external" ? InputModes.Hijack : mode.GetString()!, Change, ctx.RequestAborted).ConfigureAwait(false)
            : Change();
        if (st is not null && _captureState is not null) await _captureState.SaveAsync(sessionId).ConfigureAwait(false);
        return StatusOrNotFound(sessionId, st);

        SessionStatus? Change()
        {
            string? owner = null, newOwner = null;
            var applied = false;
            var changed = _deps.Registry.PatchSession(sessionId, def =>
            {
                // Authorization belongs to this instance, even if its id has since been reused.
                if (!ReferenceEquals(def, session)) return;
                applied = true;
                owner = def.Owner;
                changes.ForEach(change => change(def));
                newOwner = def.Owner;
            });
            if (!applied || changed is null) return null;
            if (capture is not null)
            {
                changed = _deps.Registry.Report(sessionId, status =>
                {
                    if (status.Connected && capture.Reconfigure(CaptureSettings(session!.ConnectorConfig))) status.ConfigPendingRestart = false;
                });
            }

            _visits.SessionChanged(sessionId);
            // At once, for whatever fails after this does not bring the old owner back.
            if (newOwner != owner)
            {
                Audit(ctx, "session.owner_change", p!, sessionId, session!.TenantId, new() { ["from"] = owner, ["to"] = newOwner });
            }

            return changed;
        }
    }

    /// <summary>
    /// Read the fields of <paramref name="body"/> that may change into
    /// <paramref name="changes"/>, in the order of the reference's model, or say what
    /// is wrong with the first that no session can hold.
    /// </summary>
    private static string? FirstProblem(string sessionId, Dictionary<string, JsonElement> body, List<Action<SessionDefinition>> changes)
    {
        if (Given("display_name") is { } name)
        {
            var display = "";
            if (name.Item1 is not null && LaxValue.Text(name.Item1, out display) is { } problem) return problem;
            changes.Add(def => def.DisplayName = display.Length > 0 ? display : sessionId);
        }

        if (body.ContainsKey("input_mode"))
        {
            var mode = PyStr(body, "input_mode", "");
            if (mode is not (InputModes.Open or InputModes.Hijack))
            {
                return $"Value error, invalid input_mode for {sessionId}: {mode}";
            }

            changes.Add(def => def.InputMode = mode);
        }

        if (Given("auto_start") is { } start)
        {
            if (LaxValue.Flag(start.Item1, out var autoStart) is { } problem) return problem;
            changes.Add(def => def.AutoStart = autoStart);
        }

        if (body.TryGetValue("tags", out var tags))
        {
            changes.Add(def => def.Tags = StringList(tags));
        }

        if (Given("recording_enabled") is { } record)
        {
            var recorded = false;
            if (record.Item1 is not null && LaxValue.Flag(record.Item1, out recorded) is { } problem) return problem;
            changes.Add(def => def.RecordingEnabled = record.Item1 is null ? null : recorded);
        }

        if (Given("owner") is { } given)
        {
            var owner = "";
            if (given.Item1 is not null && LaxValue.Text(given.Item1, out owner) is { } problem) return problem;
            changes.Add(def => def.Owner = given.Item1 is null ? null : owner);
        }

        if (body.ContainsKey("visibility"))
        {
            var visibility = PyStr(body, "visibility", "");
            if (!SessionDefinition.Visibilities.Contains(visibility))
            {
                return $"Value error, invalid visibility for {sessionId}: {PyText.PyRepr(visibility)}";
            }

            changes.Add(def => def.Visibility = visibility);
        }

        return null;

        ValueTuple<object?>? Given(string field) => body.TryGetValue(field, out var value) ? new(ConfigValue(value)) : null;
    }
}
