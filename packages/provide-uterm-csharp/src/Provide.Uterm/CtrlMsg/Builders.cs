//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;

namespace Provide.Uterm.CtrlMsg;

/// <summary>
/// Control-message builders mirroring provide.uterm.control_channel_builders
/// and packages/provide-uterm-go/ctrlmsg.
/// </summary>
public static class Builders
{
    private const int IdentityVersion = 1;

    private static readonly string[] ValidLinkActions = ["cmd", "focus", "key", "url"];

    private static readonly HashSet<string> LinkPatternFields =
    [
        "pattern", "action", "id", "flags", "group", "payload", "hover", "line_contains", "class",
    ];

    /// <summary>
    /// The bytes an "identity" frame's signature covers: the JSON array
    /// [version,subject,fingerprint,transport,claims] as CPython's json.dumps
    /// writes it, compact, ASCII, with sorted keys. The quotes mark where each
    /// field ends, so no text can move from one field to the next under the same
    /// signature. Numbers keep their JSON type: 1, 1.0 and true are three texts.
    /// </summary>
    /// <exception cref="ArgumentException">A value JSON cannot hold.</exception>
    public static byte[] IdentitySignaturePayload(
        object version,
        string subject,
        string fingerprint,
        string transport,
        IReadOnlyDictionary<string, object?> claims) =>
        Encoding.ASCII.GetBytes(CanonicalJson.Serialize(
            new object?[] { version, subject, fingerprint, transport, claims }));

    /// <summary>
    /// Build an "identity" control message. When <paramref name="secret"/> is
    /// non-empty, adds the lowercase hex HMAC-SHA256 of
    /// <see cref="IdentitySignaturePayload"/>.
    /// </summary>
    public static Dictionary<string, object?> MakeIdentity(
        string subject,
        IReadOnlyDictionary<string, object?>? claims = null,
        bool includeClaims = false,
        string fingerprint = "",
        string transport = "ssh",
        byte[]? secret = null)
    {
        if (string.IsNullOrEmpty(subject))
        {
            throw new ArgumentException("make_identity: 'subject' must be a non-empty string", nameof(subject));
        }

        var msg = new Dictionary<string, object?>
        {
            ["type"] = "identity",
            ["version"] = IdentityVersion,
            ["subject"] = subject,
            ["fingerprint"] = fingerprint,
            ["transport"] = transport,
        };

        if (includeClaims)
        {
            msg["claims"] = claims is null
                ? new Dictionary<string, object?>()
                : new Dictionary<string, object?>(claims);
        }

        if (secret is { Length: > 0 })
        {
            var payload = IdentitySignaturePayload(
                IdentityVersion, subject, fingerprint, transport, claims ?? new Dictionary<string, object?>());
            msg["signature"] = Convert.ToHexStringLower(HMACSHA256.HashData(secret, payload));
        }

        return msg;
    }

    public static Dictionary<string, object?> MakeSessionToken(string token, int? playerId = null)
    {
        if (string.IsNullOrEmpty(token))
        {
            throw new ArgumentException("make_session_token: 'token' must be a non-empty string", nameof(token));
        }

        var msg = new Dictionary<string, object?> { ["type"] = "session_token", ["token"] = token };
        if (playerId is not null)
        {
            msg["player_id"] = playerId.Value;
        }

        return msg;
    }

    public static Dictionary<string, object?> MakeResume(string token, int? playerId = null)
    {
        if (string.IsNullOrEmpty(token))
        {
            throw new ArgumentException("make_resume: 'token' must be a non-empty string", nameof(token));
        }

        var msg = new Dictionary<string, object?> { ["type"] = "resume", ["token"] = token };
        if (playerId is not null)
        {
            msg["player_id"] = playerId.Value;
        }

        return msg;
    }

    public static Dictionary<string, object?> MakeResumeOk() =>
        new() { ["type"] = "resume_ok" };

    public static Dictionary<string, object?> MakeResumeFailed(string? reason = null, bool includeReason = false)
    {
        var msg = new Dictionary<string, object?> { ["type"] = "resume_failed" };
        if (includeReason)
        {
            msg["reason"] = reason ?? "";
        }

        return msg;
    }

    public static Dictionary<string, object?> MakeLinkPatterns(IReadOnlyList<IReadOnlyDictionary<string, object?>> patterns)
    {
        var entries = new List<object?>();
        for (var i = 0; i < patterns.Count; i++)
        {
            try
            {
                entries.Add(ValidateLinkPatternEntry(patterns[i]));
            }
            catch (ArgumentException ex)
            {
                throw new ArgumentException($"make_link_patterns: entry[{i}] is invalid: {ex.Message}", ex);
            }
        }

        return new Dictionary<string, object?> { ["type"] = "link_patterns", ["patterns"] = entries };
    }

    private static Dictionary<string, object?> ValidateLinkPatternEntry(IReadOnlyDictionary<string, object?> entry)
    {
        var keys = entry.Keys.OrderBy(k => k, StringComparer.Ordinal).ToList();
        foreach (var k in keys)
        {
            if (!LinkPatternFields.Contains(k))
            {
                throw new ArgumentException($"unknown field \"{k}\"");
            }
        }

        if (!entry.ContainsKey("pattern"))
        {
            throw new ArgumentException("field \"pattern\" is required");
        }

        if (!entry.ContainsKey("action"))
        {
            throw new ArgumentException("field \"action\" is required");
        }

        var outMap = new Dictionary<string, object?>();
        foreach (var k in keys)
        {
            var v = entry[k];
            if (v is null && k is not ("pattern" or "action"))
            {
                continue; // an optional field sent as null is a field not sent
            }

            var err = ValidateField(k, v);
            if (err is not null)
            {
                throw new ArgumentException($"field \"{k}\" {err}");
            }

            outMap[k] = v;
        }

        return outMap;
    }

    private static string? ValidateField(string key, object? v) =>
        key switch
        {
            "pattern" or "id" or "flags" or "hover" or "line_contains" or "class" =>
                v is string ? null : "must be a string",
            "action" => v is string s
                ? ValidLinkActions.Contains(s)
                    ? null
                    : $"is invalid (\"{s}\"); must be one of [{string.Join(' ', ValidLinkActions)}]"
                : "must be a string",
            "group" => v is int or long or string ? null : "must be an int or string",
            // "payload" takes any value. Keys outside LinkPatternFields were
            // refused before validation, so nothing else reaches here.
            _ => null,
        };

    public static Dictionary<string, object?> MakePresenceUpdate(string userId, IReadOnlyDictionary<string, object?>? fields = null)
    {
        var msg = new Dictionary<string, object?> { ["type"] = "presence_update", ["user_id"] = userId };
        if (fields is null)
        {
            return msg;
        }

        foreach (var (k, v) in fields)
        {
            if (v is null)
            {
                continue;
            }

            msg[k] = v;
        }

        return msg;
    }
}
