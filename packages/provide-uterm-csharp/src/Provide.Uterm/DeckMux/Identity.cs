//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.DeckMux;

/// <summary>Opaque identity from a control-channel identity frame.</summary>
public sealed class ResolvedIdentity
{
    public required string Subject { get; init; }
    public Dictionary<string, object?> Claims { get; init; } = new();
    public string Fingerprint { get; init; } = "";
}

/// <summary>Collaborative presence record for a connected user.</summary>
public sealed class UserPresence
{
    public required string UserId { get; init; }
    public required string Name { get; init; }
    public required string Color { get; init; }
    public required string Role { get; init; }
    public required string Initials { get; init; }
}

/// <summary>Principal adapter for DeckMux presence services.</summary>
public sealed class IdentityPrincipal
{
    public string SubjectId { get; }
    public string DisplayName { get; }
    public ResolvedIdentity Identity { get; }

    public IdentityPrincipal(string subjectId, string displayName, ResolvedIdentity identity)
    {
        SubjectId = subjectId;
        DisplayName = displayName;
        Identity = identity;
    }
}

/// <summary>
/// Identity-frame parsing and presence derivation.
/// Port of packages/provide-uterm-go/deckmux/identity.go.
/// </summary>
public static class Identity
{
    /// <summary>
    /// Extract an identity from a control-channel frame, or null when it is not
    /// one: another type, a version this port does not understand, no subject, or
    /// (given <paramref name="expectedSecret"/>) no valid HMAC signature. The
    /// signature covers the version and claims as Python prints them, where 1,
    /// 1.0 and True differ, so the frame's numbers must keep the type they had on
    /// the wire, as <see cref="ControlChannel.ControlFrameDecoder"/> leaves them.
    /// </summary>
    public static ResolvedIdentity? ParseIdentityFrame(
        IReadOnlyDictionary<string, object?> frame,
        byte[]? expectedSecret = null)
    {
        if (!frame.TryGetValue("type", out var typeObj) || typeObj as string != "identity")
        {
            return null;
        }

        if (SignedVersion(frame.GetValueOrDefault("version")) is not { } version)
        {
            return null;
        }

        if (frame.GetValueOrDefault("subject") is not string subject || subject.Length == 0)
        {
            return null;
        }

        var claims = new Dictionary<string, object?>();
        if (frame.GetValueOrDefault("claims") is IDictionary<string, object?> rawClaims)
        {
            foreach (var (k, v) in rawClaims)
            {
                claims[k] = v;
            }
        }

        var fingerprint = frame.GetValueOrDefault("fingerprint") as string ?? "";

        if (expectedSecret is { Length: > 0 })
        {
            if (frame.GetValueOrDefault("signature") is not string signature || signature.Length == 0)
            {
                return null;
            }

            var transport = frame.GetValueOrDefault("transport") as string ?? "";
            string claimsStr;
            try
            {
                claimsStr = CanonicalJson.Serialize(claims);
            }
            catch (ArgumentException)
            {
                return null; // a claim no peer could have signed
            }

            var canonical = version + ":" + subject + ":" +
                            fingerprint + ":" + transport + ":" + claimsStr;
            using var hmac = new HMACSHA256(expectedSecret);
            var expected = Convert.ToHexString(hmac.ComputeHash(Encoding.UTF8.GetBytes(canonical)))
                .ToLowerInvariant();
            if (!CryptographicOperations.FixedTimeEquals(
                    Encoding.UTF8.GetBytes(signature),
                    Encoding.UTF8.GetBytes(expected)))
            {
                return null;
            }
        }

        return new ResolvedIdentity { Subject = subject, Claims = claims, Fingerprint = fingerprint };
    }

    public static UserPresence PresenceFromIdentity(
        ResolvedIdentity identity,
        string connectionId,
        ISet<string>? takenColors = null,
        string role = "viewer")
    {
        takenColors ??= new HashSet<string>();
        var claims = identity.Claims;
        var name = FirstNonempty(
            StrOrNone(claims.GetValueOrDefault("display_name")),
            StrOrNone(claims.GetValueOrDefault("display")),
            NameFromSubject(identity.Subject));
        if (name.Length == 0)
        {
            name = IdentityNames.GenerateName(connectionId);
        }

        var color = StrOrNone(claims.GetValueOrDefault("color"));
        if (color.Length == 0)
        {
            color = IdentityNames.GenerateColor(connectionId, takenColors);
        }

        var resolvedRole = StrOrNone(claims.GetValueOrDefault("role"));
        if (resolvedRole.Length == 0)
        {
            resolvedRole = role;
        }

        return new UserPresence
        {
            UserId = identity.Subject,
            Name = name,
            Color = color,
            Role = resolvedRole,
            Initials = IdentityNames.GenerateInitials(name),
        };
    }

    public static IdentityPrincipal IdentityAsPrincipal(ResolvedIdentity identity)
    {
        var claims = identity.Claims;
        var display = FirstNonempty(
            StrOrNone(claims.GetValueOrDefault("display_name")),
            StrOrNone(claims.GetValueOrDefault("display")),
            NameFromSubject(identity.Subject));
        if (display.Length == 0)
        {
            display = identity.Subject;
        }

        return new IdentityPrincipal(identity.Subject, display, identity);
    }

    /// <summary>
    /// The version as Python's f-string prints it in the signed text, or null
    /// when it is not the one understood version. Python tests membership in {1},
    /// and 1 == 1.0 == True there, so all three are accepted.
    /// </summary>
    private static string? SignedVersion(object? v) =>
        (v is JsonElement je ? ControlChannel.ControlChannelCodec.JsonElementToObject(je) : v) switch
        {
            1 or 1L => "1",
            1.0 => "1.0",
            true => "True",
            _ => null,
        };

    private static string FirstNonempty(params string[] values)
    {
        foreach (var v in values)
        {
            if (v.Length > 0)
            {
                return v;
            }
        }

        return "";
    }

    private static string StrOrNone(object? value) =>
        value is string s ? s.Trim() : "";

    private static string NameFromSubject(string subject)
    {
        var idx = subject.IndexOf(':');
        if (idx < 0)
        {
            return subject.Trim();
        }

        return subject[(idx + 1)..].Trim();
    }
}
