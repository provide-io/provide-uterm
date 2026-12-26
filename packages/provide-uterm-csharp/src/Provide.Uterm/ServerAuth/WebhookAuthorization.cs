//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// Authorization provider that delegates every decision to an external webhook
/// (Go WebhookAuthorizationProvider parity). When <see cref="Secret"/> is non-empty,
/// responses must carry a valid X-Uterm-Signature (fail closed on unsigned allow).
/// </summary>
public sealed class WebhookAuthorizationProvider : IAuthorizationProvider, IDisposable
{
    private readonly Server.OperatorWebhook _webhook;

    public string Url => _webhook.Url;
    public string Secret => _webhook.Secret;
    public double TimeoutS => _webhook.TimeoutS;
    public bool RequireSignedResponse => _webhook.RequireSignedResponse;

    /// <summary>Injectable clock (Unix seconds). Defaults to wall clock.</summary>
    public Func<double> Now
    {
        get => _webhook.Now;
        set => _webhook.Now = value;
    }

    public WebhookAuthorizationProvider(string url, string secret, double timeoutS = 2.0, HttpClient? httpClient = null, ServerConfig.EgressProxy? egressProxy = null) =>
        _webhook = new Server.OperatorWebhook(url, secret, timeoutS, httpClient, egressProxy);

    public void Dispose() => _webhook.Dispose();

    public bool HasCapability(Principal p, string capability) => Check(p, capability, null);

    public bool IsAdmin(Principal p) => Check(p, "admin", null);

    public bool IsOwner(Principal p, SessionDefinition session) =>
        Check(p, "session.owner", ContextSession(session));

    public bool CanReadSession(Principal p, SessionDefinition session) =>
        Check(p, "session.read", ContextSession(session));

    public bool CanReadRecording(Principal p, SessionDefinition session) =>
        Check(p, "session.recording.read", ContextSession(session));

    public bool CanCreateSession(Principal p) => Check(p, "session.control.create", null);

    public bool CanMutateSession(Principal p, SessionDefinition session, string action) =>
        Check(p, action, ContextSession(session));

    public bool CanReadProfile(Principal p, Server.ConnectionProfile profile) =>
        Check(p, "profile.read", new() { ["profile_id"] = profile.ProfileId });

    public bool CanMutateProfile(Principal p, Server.ConnectionProfile profile) =>
        Check(p, "profile.mutate", new() { ["profile_id"] = profile.ProfileId });

    public StringSet CapabilitiesFor(Principal p)
    {
        if (p is null)
        {
            return new StringSet();
        }

        try
        {
            var payload = new Dictionary<string, object?>
            {
                ["subject_id"] = p.SubjectId,
                ["tenant_id"] = p.TenantId,
                ["action"] = "capabilities",
            };
            var body = JsonSerializer.SerializeToUtf8Bytes(payload);
            var raw = Post(body);
            if (raw is null)
            {
                return new StringSet();
            }

            using var doc = JsonDocument.Parse(raw);
            if (!doc.RootElement.TryGetProperty("capabilities", out var caps) || caps.ValueKind != JsonValueKind.Array)
            {
                return new StringSet();
            }

            var set = new StringSet();
            foreach (var item in caps.EnumerateArray())
            {
                if (item.ValueKind == JsonValueKind.String)
                {
                    var s = item.GetString();
                    if (!string.IsNullOrEmpty(s)) set.Add(s);
                }
            }

            return set;
        }
        catch (Exception)
        {
            return new StringSet();
        }
    }

    public string ResolveBrowserRole(Principal p, SessionDefinition session)
    {
        if (p is null)
        {
            return "viewer";
        }

        try
        {
            var payload = new Dictionary<string, object?>
            {
                ["principal"] = new Dictionary<string, object?>
                {
                    ["subject_id"] = p.SubjectId,
                    ["tenant_id"] = p.TenantId,
                    ["roles"] = p.Roles.ToList(),
                },
                ["session_id"] = session.SessionId,
                ["action"] = "resolve_role",
            };
            var body = JsonSerializer.SerializeToUtf8Bytes(payload);
            var raw = Post(body);
            if (raw is null)
            {
                return "viewer";
            }

            using var doc = JsonDocument.Parse(raw);
            if (!doc.RootElement.TryGetProperty("role", out var roleEl) || roleEl.ValueKind != JsonValueKind.String)
            {
                return "viewer";
            }

            var role = (roleEl.GetString() ?? "").Trim().ToLowerInvariant();
            return role is "admin" or "operator" or "viewer" ? role : "viewer";
        }
        catch (Exception)
        {
            return "viewer";
        }
    }

    public override string ToString() => $"WebhookAuthorizationProvider({Url})";

    private static Dictionary<string, object?> ContextSession(SessionDefinition session) =>
        new() { ["session_id"] = session.SessionId };

    private bool Check(Principal? p, string action, Dictionary<string, object?>? extra)
    {
        if (p is null)
        {
            return false;
        }

        extra ??= new Dictionary<string, object?>();
        try
        {
            var payload = new Dictionary<string, object?>
            {
                ["principal"] = new Dictionary<string, object?>
                {
                    ["subject_id"] = p.SubjectId,
                    ["tenant_id"] = p.TenantId,
                    ["roles"] = p.Roles.ToList(),
                    ["scopes"] = p.Scopes.ToList(),
                    ["claims"] = p.Claims,
                },
                ["action"] = action,
                ["context"] = extra,
            };
            var body = JsonSerializer.SerializeToUtf8Bytes(payload);
            var raw = Post(body);
            if (raw is null)
            {
                return false;
            }

            using var doc = JsonDocument.Parse(raw);
            return doc.RootElement.TryGetProperty("allow", out var allow) && allow.ValueKind == JsonValueKind.True;
        }
        catch (Exception)
        {
            return false;
        }
    }

    // IAuthorizationProvider is synchronous; ASP.NET Core has no synchronization context to deadlock.
    private byte[]? Post(byte[] body) => _webhook.PostAsync(body).GetAwaiter().GetResult();
}
