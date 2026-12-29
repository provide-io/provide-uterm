//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;

namespace Provide.Uterm.Server;

/// <summary>
/// Registering the SSH keys that people log in with through a gateway. Port of
/// <c>routes/ssh_keys.py</c>; the rules are those of <c>docs/decisions/ard-ssh-gateway-login.md</c>.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>
    /// Where a person registers a key. A gateway names it to whoever it refuses, and it does not
    /// know where the server has its other pages.
    /// </summary>
    internal const string SshKeysPage = "/app/ssh-keys";

    private const int MaxSubjectChars = 256;

    /// <summary>What makes it a key for somebody else. All three are given, or none.</summary>
    private static readonly string[] GivenFields = ["subject", "role", "expires_in_s"];

    private static readonly string[] KeyFields = ["public_key", "name", .. GivenFields];

    private void MapSshKeyRoutes(WebApplication app)
    {
        app.MapGet("/api/ssh-keys", (Delegate)HandleListSshKeys);
        app.MapPost("/api/ssh-keys", (Delegate)HandleAddSshKey);
        // A fingerprint may hold a slash.
        app.MapDelete("/api/ssh-keys/{**fingerprint}", (Delegate)HandleRemoveSshKey);
        var page = UiPaths.MountPrefix(_deps.Config.Ui.AppPath, "/app") + "/ssh-keys";
        app.MapGet(page, (Delegate)((HttpContext ctx) => ServerPage(ctx, "ssh-keys")));
        if (page == SshKeysPage) return;

        // Relative, so that it holds behind a proxy that serves this below a path.
        app.MapGet(SshKeysPage, () => Results.Redirect($"..{page}", permanent: false, preserveMethod: true));
    }

    private Dictionary<string, object?> ShownKey(SshKeyRecord record) => new()
    {
        ["fingerprint"] = record.Fingerprint,
        ["public_key"] = record.PublicKey,
        ["key_type"] = record.KeyType,
        ["name"] = record.Name,
        ["subject_id"] = record.SubjectId,
        ["tenant_id"] = record.TenantId,
        ["role"] = record.Role,
        ["created_at"] = record.CreatedAt,
        ["created_by"] = record.CreatedBy,
        ["last_seen_at"] = record.LastSeenAt,
        ["last_used_at"] = record.LastUsedAt,
        ["expires_at"] = record.ExpiresAt,
        ["refused"] = _gateways!.Keys.WhyRefused(record),
    };

    /// <summary>The caller's own keys or, for an admin who asks, those of their tenant: all, if they have none.</summary>
    private async Task<IResult> HandleListSshKeys(HttpContext ctx)
    {
        var caller = await Authenticate(ctx).ConfigureAwait(false);
        var (everybody, refusal) = QueryFlag(ctx, "all");
        if (refusal is not null) return refusal;
        if (everybody && !_deps.Authz.IsAdmin(caller)) return DetailError(403, "admin role required");
        var records = await _gateways!.Keys.ListForAsync(caller, everybody).ConfigureAwait(false);
        return Results.Json(records.Select(ShownKey));
    }

    /// <summary>Register a key: the caller's own or, if they are an admin, somebody else's.</summary>
    private async Task<IResult> HandleAddSshKey(HttpContext ctx)
    {
        var caller = await Authenticate(ctx).ConfigureAwait(false);
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (!SshKeys.IsOrdinarySignIn(caller) || ctx.Request.Headers.ContainsKey("X-Api-Key"))
        {
            return DetailError(403, "sign in yourself to add an SSH key");
        }

        var isGiven = GivenFields.Any(body.ContainsKey);
        if (isGiven && !_deps.Authz.IsAdmin(caller)) return DetailError(403, "admin role required");
        if (body.Keys.Except(KeyFields).Any()) return DetailError(422, "only public_key, name, subject, role and expires_in_s are taken");
        try
        {
            var (key, name) = KeyIn(body);
            var keys = _gateways!.Keys;
            var record = await (isGiven ? GiveAsync(keys, caller, key, name, body) : keys.AddOwnAsync(caller, key, name)).ConfigureAwait(false);
            AuditKey(ctx, "ssh_key.add", caller, record, ("role", record.Role), ("expires_at", record.ExpiresAt));
            return Results.Json(ShownKey(record));
        }
        catch (FormatException unusable)
        {
            return DetailError(422, unusable.Message);
        }
        catch (SshKeyRefusedException refused)
        {
            return DetailError(409, refused.Message);
        }
    }

    /// <exception cref="FormatException">The body holds no key, or no name for it.</exception>
    private static (SshPublicKey Key, string Name) KeyIn(Dictionary<string, JsonElement> body)
    {
        var key = SshPublicKey.Parse(TextOf(body, "public_key") ?? throw new FormatException("public_key must be the line of a public key"));
        return TextOf(body, "name") is { } given && PlainText.NameOfKey(given) is { } name
            ? (key, name)
            : throw new FormatException($"name must be 1 to {PlainText.MaxKeyNameChars} visible characters");
    }

    /// <summary>An admin gives a key to somebody. To whom, what it may do and for how long: all of it has to be said.</summary>
    private static Task<SshKeyRecord> GiveAsync(SshKeys keys, Principal admin, SshPublicKey key, string name, Dictionary<string, JsonElement> body)
    {
        if (TextOf(body, "subject") is not { } subject || !PlainText.Is(subject, MaxSubjectChars) || !SshKeys.MayBeAPerson(subject))
        {
            throw new FormatException("subject must name the person or the program");
        }

        if (TextOf(body, "role") is not ("viewer" or "operator" or "admin")) throw new FormatException("role must be viewer, operator or admin");

        // Not every language tells 60.0 from 60, so both are taken. Text is not.
        return body.GetValueOrDefault("expires_in_s") is { ValueKind: JsonValueKind.Number } given
            && given.GetDouble() is >= SshKeys.MinLifetimeS and <= SshKeys.MaxLifetimeS and var seconds
            && double.IsInteger(seconds)
                ? keys.AddForAsync(admin, key, name, subject, TextOf(body, "role")!, (int)seconds)
                : throw new FormatException($"expires_in_s must be a whole number from {SshKeys.MinLifetimeS} to {SshKeys.MaxLifetimeS}");
    }

    private static string? TextOf(Dictionary<string, JsonElement> body, string key) =>
        body.GetValueOrDefault(key) is { ValueKind: JsonValueKind.String } text ? text.GetString() : null;

    /// <summary>Remove a key, and end what was opened with it.</summary>
    private async Task<IResult> HandleRemoveSshKey(HttpContext ctx, string? fingerprint)
    {
        var caller = await Authenticate(ctx).ConfigureAwait(false);
        var asAdmin = _deps.Authz.IsAdmin(caller);
        if (!asAdmin && !SshKeys.IsOrdinarySignIn(caller)) return DetailError(403, "sign in yourself to remove an SSH key");

        // The one sign that the host leaves as it was sent.
        fingerprint = (fingerprint ?? "").Replace("%2F", "/", StringComparison.OrdinalIgnoreCase);
        if (await _gateways!.Keys.RemoveAsync(fingerprint, caller, asAdmin).ConfigureAwait(false) is not { } record)
        {
            return DetailError(404, "unknown SSH key");
        }

        AuditKey(ctx, "ssh_key.remove", caller, record);
        await _gateways.RecheckAsync(fingerprint).ConfigureAwait(false);
        return Results.Json(new { ok = true, fingerprint });
    }

    private void AuditKey(HttpContext ctx, string action, Principal caller, SshKeyRecord record, params (string Name, object? Value)[] more)
    {
        var detail = new Dictionary<string, object?>
        {
            ["fingerprint"] = record.Fingerprint,
            ["subject"] = record.SubjectId,
            ["tenant_id"] = record.TenantId,
            ["name"] = record.Name,
        };
        foreach (var (name, value) in more) detail[name] = value;
        Audit(ctx, action, caller, detail: detail);
    }
}
