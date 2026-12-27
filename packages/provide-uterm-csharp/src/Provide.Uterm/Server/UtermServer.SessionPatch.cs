//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Frames;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    private async Task<IResult> HandlePatchSession(HttpContext ctx, string sessionId)
    {
        var (principal, definition, refusal) = await TryGatedSession(ctx, sessionId, "session.control.update").ConfigureAwait(false);
        if (refusal is not null) return refusal;
        Dictionary<string, JsonElement>? body;
        try
        {
            body = await JsonSerializer.DeserializeAsync<Dictionary<string, JsonElement>>(
                ctx.Request.Body, cancellationToken: ctx.RequestAborted).ConfigureAwait(false);
        }
        catch (JsonException)
        {
            body = null;
        }

        if (body is null) return DetailError(422, "session update must be an object");
        if (body.ContainsKey("owner") && !_deps.Authz.IsAdmin(principal!))
            return DetailError(403, "admin privileges required to reassign owner");

        var changes = new List<Action<SessionDefinition>>();
        if (ReadSessionPatch(sessionId, body, changes, out var config) is { } problem)
            return DetailError(422, problem);
        if (changes.Count == 0)
            return StatusOrNotFound(sessionId, _deps.Registry.TryGetStatus(sessionId, out var current) ? current : null);

        // The connector type is immutable. Check the entire effective target before
        // committing even unrelated changes or releasing an operator's lease.
        var session = definition!;
        var target = config ?? session.ConnectorConfig;
        if (await PatchTargetRefusalAsync(session.ConnectorType, target, ctx.RequestAborted).ConfigureAwait(false) is { } blocked)
            return DetailError(422, blocked);

        // This host has no capture worker that can validate the live socket and
        // terminal geometry. Never claim to have rewired a running capture.
        if (config is not null && session.ConnectorType.Equals("pty_capture", StringComparison.OrdinalIgnoreCase)
            && _deps.Registry.TryGetStatus(sessionId, out var capture) && capture.Connected)
            return DetailError(422, "live pty_capture connector_config updates are not supported");

        if (_deps.Registry is not IAtomicSessionRegistry registry)
        {
            // Legacy providers can only commit metadata. Do not partially
            // apply it when the same request includes an unsupported change.
            if (body.Keys.Any(key => key is "input_mode" or "connector_config" or "owner" or "auto_start" or "recording_enabled"))
                return DetailError(422, "this session registry supports only display_name, visibility and tags updates");

            var metadata = new SessionDefinition();
            changes.ForEach(change => change(metadata));
            return StatusOrNotFound(sessionId, _deps.Registry.PatchSession(sessionId,
                body.ContainsKey("display_name") ? metadata.DisplayName : null,
                body.ContainsKey("visibility") ? metadata.Visibility : null,
                body.ContainsKey("tags") ? metadata.Tags : null));
        }

        var mode = body.TryGetValue("input_mode", out var value) ? value.GetString() : null;
        if (mode == InputModes.Open)
            await _deps.Hub.Conn.ForceReleaseHijackAsync(sessionId, ctx.RequestAborted).ConfigureAwait(false);
        var status = registry.PatchSession(session, def => changes.ForEach(change => change(def)));
        if (status is not null && mode is not null)
        {
            _deps.Hub.Router.SetInputMode(sessionId, mode);
            if (_workerLinks.TryGetValue(sessionId, out var link))
                await link.SetModeAsync(mode, ctx.RequestAborted).ConfigureAwait(false);
        }

        return StatusOrNotFound(sessionId, status);
    }

    // The reference collects connector_config before validating fields in model order.
    // Build the change without touching the live definition.
    private static string? ReadSessionPatch(string id, Dictionary<string, JsonElement> body,
        List<Action<SessionDefinition>> changes, out Dictionary<string, object?>? replacement)
    {
        replacement = null;
        if (body.TryGetValue("connector_config", out var config))
        {
            if (config.ValueKind != JsonValueKind.Object) return "connector_config must be an object";
            Dictionary<string, object?> parsed;
            try { parsed = (Dictionary<string, object?>)FrameCodec.JsonToObject(config)!; }
            catch (ArgumentException) { return "connector_config contains duplicate keys"; }
            replacement = parsed;
            changes.Add(def => def.ConnectorConfig = parsed);
        }

        if (body.TryGetValue("display_name", out var display))
        {
            if (display.ValueKind is not (JsonValueKind.String or JsonValueKind.Null)) return "Input should be a valid string";
            var name = display.GetString();
            changes.Add(def => def.DisplayName = string.IsNullOrEmpty(name) ? id : name);
        }

        if (body.TryGetValue("input_mode", out var mode))
        {
            var input = mode.ValueKind == JsonValueKind.String ? mode.GetString() : null;
            if (input is null) return $"Value error, invalid input_mode for {id}: {PatchValue(mode)}";
            if (input is not (InputModes.Open or InputModes.Hijack)) return $"Value error, invalid input_mode for {id}: {input}";
            changes.Add(def => def.InputMode = input);
        }

        if (body.TryGetValue("auto_start", out var start))
        {
            if (ReadFlag(start, out var enabled) is { } invalid) return invalid;
            changes.Add(def => def.AutoStart = enabled);
        }

        if (body.TryGetValue("tags", out var tags))
        {
            if (tags.ValueKind != JsonValueKind.Array) return "Input should be a valid list";
            if (tags.EnumerateArray().Any(tag => tag.ValueKind != JsonValueKind.String))
                return "Input should be a valid string";
            var labels = tags.EnumerateArray().Select(tag => tag.GetString()!).ToList();
            changes.Add(def => def.Tags = labels);
        }

        if (body.TryGetValue("recording_enabled", out var recording))
        {
            var enabled = false;
            if (recording.ValueKind != JsonValueKind.Null && ReadFlag(recording, out enabled) is { } invalid) return invalid;
            changes.Add(def => def.RecordingEnabled = recording.ValueKind == JsonValueKind.Null ? null : enabled);
        }

        if (body.TryGetValue("owner", out var owner))
        {
            if (owner.ValueKind is not (JsonValueKind.String or JsonValueKind.Null)) return "Input should be a valid string";
            changes.Add(def => def.Owner = owner.GetString());
        }

        if (body.TryGetValue("visibility", out var visibility))
        {
            if (visibility.ValueKind != JsonValueKind.String)
                return $"Value error, invalid visibility for {id}: {PatchValue(visibility)}";
            var access = visibility.GetString();
            if (access is not ("private" or "operator" or "public")) return $"Value error, invalid visibility for {id}: '{access}'";
            changes.Add(def => def.Visibility = access);
        }

        return null;
    }

    private static string PatchValue(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.Null => "None",
        JsonValueKind.True => "True",
        JsonValueKind.False => "False",
        _ => value.GetRawText(),
    };

    private static string? ReadFlag(JsonElement value, out bool enabled)
    {
        enabled = false;
        if (value.ValueKind is JsonValueKind.True or JsonValueKind.False)
        {
            enabled = value.GetBoolean();
            return null;
        }

        if (value.ValueKind == JsonValueKind.Number && value.GetDouble() is 0 or 1)
        {
            enabled = value.GetDouble() == 1;
            return null;
        }

        if (value.ValueKind == JsonValueKind.String)
        {
            var text = value.GetString()!.ToLowerInvariant();
            enabled = text is "true" or "t" or "yes" or "y" or "on" or "1";
            if (enabled || text is "false" or "f" or "no" or "n" or "off" or "0") return null;
        }

        return value.ValueKind is JsonValueKind.String or JsonValueKind.Number
            ? "Input should be a valid boolean, unable to interpret input" : "Input should be a valid boolean";
    }

    private async Task<string?> PatchTargetRefusalAsync(string type, Dictionary<string, object?> config, CancellationToken ct)
    {
        string? host;
        switch (type.Trim().ToLowerInvariant())
        {
            case "ssh" when config.GetValueOrDefault("client_key_path") is not null:
                return "ssh connector_config.client_key_path is not supported";
            case "ssh":
            case "telnet":
                host = config.GetValueOrDefault("host")?.ToString();
                break;
            case "websocket":
                if (config.GetValueOrDefault("url") is not string url) return "websocket connector requires connector_config.url";
                if (!Uri.TryCreate(url, UriKind.Absolute, out var uri))
                    return "websocket connector_config.url must include a host";
                if (uri.Scheme is not ("ws" or "wss")) return "websocket connector_config.url scheme must be ws or wss";
                host = uri.IdnHost;
                break;
            default:
                return null;
        }

        if (host is null) return null;
        try
        {
            await EgressGuard.AssertConnectorTargetAllowedAsync(host, _deps.Config.Security.BlockPrivateConnectorTargets, ct).ConfigureAwait(false);
            return null;
        }
        catch (InvalidOperationException refused) { return refused.Message; }
    }
}
