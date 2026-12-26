//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>Connection profiles: of their owner, or shared within a tenant.</summary>
public sealed partial class UtermServer
{
    private void MapProfileRoutes(WebApplication app)
    {
        app.MapGet("/api/profiles", (Delegate)HandleListProfiles);
        app.MapPost("/api/profiles", (Delegate)HandleCreateProfile);
        app.MapGet("/api/profiles/{profileId}", (Delegate)HandleGetProfile);
        app.MapPut("/api/profiles/{profileId}", (Delegate)HandleUpdateProfile);
        app.MapDelete("/api/profiles/{profileId}", (Delegate)HandleDeleteProfile);
        app.MapPost("/api/profiles/{profileId}/connect", (Delegate)HandleConnectProfile);
    }

    private IProfileStore EnsureProfiles() =>
        _deps.Profiles ?? (_lazyProfiles ??= new InMemoryProfileStore());

    private IProfileStore? _lazyProfiles;

    /// <summary>The profile of that id. One of another tenant is answered as one that is not there.</summary>
    private bool TryKnownProfile(Principal p, string profileId, out ConnectionProfile profile)
    {
        profile = EnsureProfiles().GetProfile(profileId)!;
        return profile is not null && _deps.Authz.Belongs(p, profile);
    }

    private async Task<IResult> HandleListProfiles(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var store = EnsureProfiles();
        var list = store.ListProfiles(_deps.Authz.IsAdmin(p) ? null : p.SubjectId)
            .Where(one => _deps.Authz.CanUseConnector(p, one.ConnectorType) && _deps.Authz.Belongs(p, one));
        return Results.Json(list.Select(ProfileDto), JsonOpts);
    }

    private async Task<IResult> HandleCreateProfile(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (!_deps.Authz.CanCreateSession(p) || !_deps.Authz.CanUseConnector(p, Str(body, "connector_type")))
        {
            return DetailError(403, "insufficient privileges");
        }

        if (HostProgramRefusal(p, Str(body, "connector_type")) is { } noProgram) return noProgram;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        int? port = null;
        if (body.TryGetValue("port", out var portEl) && !IsFalsy(portEl))
        {
            (port, var badPort) = WholeNumber(body, "port");
            if (badPort is not null) return badPort;
        }

        var connectorType = Str(body, "connector_type");
        if (string.IsNullOrWhiteSpace(connectorType)) connectorType = "ssh";
        var inputMode = Str(body, "input_mode", "open");
        var visibility = Str(body, "visibility", "private");
        if ((ChoiceRefusal(connectorType, "ssh", "telnet", "websocket", "ushell", "shell")
            ?? ChoiceRefusal(inputMode, "open", "hijack") ?? ChoiceRefusal(visibility, "private", "shared")) is { } badChoice)
        {
            return badChoice;
        }

        var now = _clock.Wall();
        var profile = new ConnectionProfile
        {
            ProfileId = "profile-" + Guid.NewGuid().ToString("N")[..12],
            Owner = p.SubjectId,
            TenantId = p.TenantId,
            Name = string.IsNullOrWhiteSpace(Str(body, "name")) ? "Unnamed" : Str(body, "name").Trim(),
            ConnectorType = connectorType,
            Host = NullIfEmpty(Str(body, "host")),
            Port = port,
            Username = NullIfEmpty(Str(body, "username")),
            InputMode = inputMode,
            RecordingEnabled = body.TryGetValue("recording_enabled", out var recorded) && !IsFalsy(recorded),
            Visibility = visibility,
            CreatedAt = now,
            UpdatedAt = now,
        };
        if (body.TryGetValue("tags", out var tags) && tags.ValueKind == JsonValueKind.Array)
        {
            profile.Tags = StringList(tags);
        }

        var created = EnsureProfiles().CreateProfile(profile);
        Provide.Telemetry.Metrics.Counter("profiles_created_total").Add(1);
        return Results.Json(ProfileDto(created), JsonOpts);
    }

    private async Task<IResult> HandleGetProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownProfile(p, profileId, out var profile)) return DetailError(404, "unknown profile: " + profileId);
        if (!_deps.Authz.CanReadProfile(p, profile)) return DetailError(403, "insufficient privileges");
        return Results.Json(ProfileDto(profile), JsonOpts);
    }

    private async Task<IResult> HandleUpdateProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownProfile(p, profileId, out var existing)) return DetailError(404, "unknown profile: " + profileId);
        if (!_deps.Authz.CanMutateProfile(p, existing)) return DetailError(403, "insufficient privileges");
        if (HostProgramRefusal(p, existing.ConnectorType) is { } noProgram) return noProgram;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        var (port, badPort) = WholeNumber(body, "port");
        if (body.TryGetValue("port", out var given) && given.ValueKind == JsonValueKind.Number && given.GetDouble() % 1 != 0)
        {
            // A new profile's port loses its fraction; the reference's model takes none.
            badPort = DetailError(422, "port must be a whole number");
        }

        var recordingEnabled = existing.RecordingEnabled;
        var badRecording = body.TryGetValue("recording_enabled", out var recorded)
            ? LaxValue.Flag(ControlChannelCodec.JsonElementToObject(recorded), out recordingEnabled)
            : null;
        if ((badPort
            ?? (badRecording is null ? null : DetailError(422, "recording_enabled: " + badRecording))
            ?? ChoiceRefusal(Str(body, "input_mode", existing.InputMode), "open", "hijack")
            ?? ChoiceRefusal(Str(body, "visibility", existing.Visibility), "private", "shared")) is { } refusal)
        {
            return refusal;
        }

        var updated = EnsureProfiles().UpdateProfile(profileId, prof =>
        {
            if (body.ContainsKey("name")) prof.Name = Str(body, "name", prof.Name);
            if (body.ContainsKey("host")) prof.Host = NullIfEmpty(Str(body, "host"));
            if (body.ContainsKey("username")) prof.Username = NullIfEmpty(Str(body, "username"));
            prof.RecordingEnabled = recordingEnabled;
            if (body.ContainsKey("visibility")) prof.Visibility = Str(body, "visibility", prof.Visibility);
            if (body.ContainsKey("input_mode")) prof.InputMode = Str(body, "input_mode", prof.InputMode);
            if (body.ContainsKey("port")) prof.Port = port;
            if (body.TryGetValue("tags", out var tags) && tags.ValueKind == JsonValueKind.Array)
            {
                prof.Tags = StringList(tags);
            }
        });
        return updated is null
            ? DetailError(404, "unknown profile: " + profileId)
            : Results.Json(ProfileDto(updated), JsonOpts);
    }

    private async Task<IResult> HandleDeleteProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownProfile(p, profileId, out var existing)) return DetailError(404, "unknown profile: " + profileId);
        if (!_deps.Authz.CanMutateProfile(p, existing)) return DetailError(403, "insufficient privileges");
        EnsureProfiles().DeleteProfile(profileId);
        return Results.Json(new { ok = true }, JsonOpts);
    }

    private async Task<IResult> HandleConnectProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownProfile(p, profileId, out var profile)) return DetailError(404, "unknown profile: " + profileId);
        if (!_deps.Authz.CanReadProfile(p, profile) || !_deps.Authz.CanCreateSession(p))
        {
            return DetailError(403, "insufficient privileges");
        }

        if (HostProgramRefusal(p, profile.ConnectorType) is { } noProgram) return noProgram;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        // Wire parity with Go handleConnectProfile: fold profile fields into connector_config.
        var connectorConfig = new Dictionary<string, object?>(StringComparer.Ordinal);
        if (!string.IsNullOrWhiteSpace(profile.Host)) connectorConfig["host"] = profile.Host;
        if (profile.Port is > 0) connectorConfig["port"] = profile.Port.Value;
        if (!string.IsNullOrWhiteSpace(profile.Username)) connectorConfig["username"] = profile.Username;
        var password = Str(body, "password");
        if (!string.IsNullOrEmpty(password))
        {
            connectorConfig["password"] = password; // pragma: allowlist secret
        }

        var answer = await ConnectNewSessionAsync(ctx, p, new SessionDefinition
        {
            DisplayName = profile.Name,
            ConnectorType = profile.ConnectorType,
            InputMode = profile.InputMode,
            Tags = profile.Tags.ToList(),
            RecordingEnabled = profile.RecordingEnabled ? true : null,
            ConnectorConfig = connectorConfig,
        }).ConfigureAwait(false);
        Provide.Telemetry.Metrics.Counter("profile_connect_total").Add(1);
        return answer;
    }

    private static Dictionary<string, object?> ProfileDto(ConnectionProfile p) => new()
    {
        ["profile_id"] = p.ProfileId,
        ["owner"] = p.Owner,
        ["tenant_id"] = p.TenantId,
        ["name"] = p.Name,
        ["connector_type"] = p.ConnectorType,
        ["host"] = p.Host,
        ["port"] = p.Port,
        ["username"] = p.Username,
        ["tags"] = p.Tags,
        ["input_mode"] = p.InputMode,
        ["recording_enabled"] = p.RecordingEnabled,
        ["visibility"] = p.Visibility,
        ["created_at"] = p.CreatedAt,
        ["updated_at"] = p.UpdatedAt,
    };
}
