//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    // A login reported by another server is only a placeholder for its tunnel.
    // It never executes anything here, and this server never forwards it again.
    private async Task<IResult> HandlePamEvent(HttpContext ctx)
    {
        var caller = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.HasRole(caller, "operator") && !_deps.Authz.HasRole(caller, "admin"))
            return DetailError(403, "insufficient role privileges");
        if (!_deps.Authz.CanCreateSession(caller)) return DetailError(403, "insufficient privileges");

        var (body, bad) = await ReadBody(ctx, otherwise: () => Results.Json(new { error = "invalid_json" }, statusCode: 400)).ConfigureAwait(false);
        if (bad is not null) return bad;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        string Or(string field, string otherwise = "") => Truthy(body, field) == true ? Str(body, field) : otherwise;
        var kind = Or("event");
        if (kind is not ("open" or "close")) return Results.Json(new { error = "unknown_event", @event = kind }, statusCode: 422);
        var username = Or("username");
        if (username.Length == 0) return Results.Json(new { error = "missing_username" }, statusCode: 422);
        var tty = Or("tty");
        var slug = Regex.Replace(tty[(tty.LastIndexOf('/') + 1)..], "[^a-zA-Z0-9]+", "-").Trim('-');
        var id = $"pam-{username}-{(slug.Length == 0 ? "tty" : slug)}";

        SessionDefinition? Known() => _deps.Registry.TryGetDefinition(id, out var held) && _deps.Authz.Belongs(caller, held) ? held : null;

        if (kind == "close")
        {
            if (Known() is { } login) await DeleteSessionAsync(id, login).ConfigureAwait(false);
        }
        else
        {
            if (SessionIdError(id) is { } invalid) return DetailError(422, $"{invalid}, got: {PyText.PyRepr(id)}");
            if (await ReserveForCreateAsync(id).ConfigureAwait(false) is { } conflict)
            {
                if (Known() is null) return DetailError(409, conflict);
            }
            else
            {
                try
                {
                    await RetireSessionRecordingAsync(id).ConfigureAwait(false);
                    var def = new SessionDefinition
                    {
                        SessionId = id, DisplayName = $"{username} ({(tty.Length == 0 ? "pam" : tty)})",
                        Owner = username, TenantId = caller.TenantId, Visibility = "operator",
                        Tags = ["pam", Or("mode", "notify"), username], AutoStart = false, RecordingEnabled = false,
                    };
                    if (InsertNewSession(def) is { } full) return DetailError(409, full);
                }
                finally { ReleaseId(id); }
            }
        }

        return Results.Json(new { ok = true, session_id = id, action = kind == "open" ? "created" : "deleted" });
    }
}
