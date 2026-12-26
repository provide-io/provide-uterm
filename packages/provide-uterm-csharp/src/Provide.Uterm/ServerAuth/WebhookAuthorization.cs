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

    // No answer grants no capabilities.
    public StringSet CapabilitiesFor(Principal p) => p is null ? [] : Ask(
        new()
        {
            ["subject_id"] = p.SubjectId,
            ["tenant_id"] = p.TenantId,
            ["action"] = "capabilities",
        },
        said => said.TryGetProperty("capabilities", out var caps)
            ? StringSet.Of([.. caps.EnumerateArray()
                .Where(item => item.ValueKind == JsonValueKind.String && item.GetString()!.Length > 0)
                .Select(item => item.GetString()!)])
            : [],
        []);

    // No answer resolves to the least privileged role.
    public string ResolveBrowserRole(Principal p, SessionDefinition session) => p is null ? "viewer" : Ask(
        new()
        {
            ["principal"] = new Dictionary<string, object?>
            {
                ["subject_id"] = p.SubjectId,
                ["tenant_id"] = p.TenantId,
                ["roles"] = p.Roles.ToList(),
            },
            ["session_id"] = session.SessionId,
            ["action"] = "resolve_role",
        },
        said => said.TryGetProperty("role", out var role) && role.ValueKind == JsonValueKind.String
            && role.GetString()!.Trim().ToLowerInvariant() is "admin" or "operator" or "viewer"
                ? role.GetString()!.Trim().ToLowerInvariant()
                : "viewer",
        "viewer");

    public override string ToString() => $"WebhookAuthorizationProvider({Url})";

    private static Dictionary<string, object?> ContextSession(SessionDefinition session) =>
        new() { ["session_id"] = session.SessionId };

    private bool Check(Principal? p, string action, Dictionary<string, object?>? extra) => p is not null && Ask(
        new()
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
            ["context"] = extra ?? [],
        },
        said => said.TryGetProperty("allow", out var allow) && allow.ValueKind == JsonValueKind.True,
        false);

    // The first question that got no answer, for whoever listens on this thread.
    [ThreadStatic]
    private static string? s_unanswered;

    /// <summary>
    /// What <paramref name="ask"/> comes to, and the first question on the way that an engine gave
    /// no answer to, or null. A question is asked on the thread of whoever asks it.
    /// </summary>
    internal static (T Said, string? Unanswered) Listening<T>(Func<T> ask)
    {
        s_unanswered = null;
        return (ask(), s_unanswered);
    }

    /// <summary>
    /// What <paramref name="read"/> makes of the engine's answer; <paramref name="otherwise"/> if
    /// it gives none. A refused address, an engine that is away or fails, a signature that is not
    /// its own and a body that says nothing are all no answer.
    /// </summary>
    private T Ask<T>(Dictionary<string, object?> question, Func<JsonElement, T> read, T otherwise)
    {
        try
        {
            // IAuthorizationProvider is synchronous; ASP.NET Core has no synchronization context to deadlock.
            if (_webhook.PostAsync(JsonSerializer.SerializeToUtf8Bytes(question)).GetAwaiter().GetResult() is { } raw)
            {
                using var said = JsonDocument.Parse(raw);
                return read(said.RootElement);
            }
        }
        catch (Exception)
        {
            // It says nothing that could be used.
        }

        s_unanswered ??= (string)question["action"]!;
        return otherwise;
    }
}
