//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Shell;

/// <summary>
/// The entry of a session in the registry, as a person may see it. A tunnel's tokens and
/// invitations are in the same document, as itself or as a digest. They are for the
/// session's object, and for nobody who reads the entry.
/// </summary>
internal static partial class SessionEntry
{
    private static readonly HashSet<string> TunnelSecrets = new(StringComparer.Ordinal)
    {
        "worker_token", "worker_token_hash",
        "share_token", "share_token_hash", "share_invite_token", "share_invite_hash",
        "control_token", "control_token_hash", "control_invite_token", "control_invite_hash",
    };

    [GeneratedRegex(@"(?<![\ud800-\udbff])[\udc00-\udfff]|[\ud800-\udbff](?![\udc00-\udfff])")]
    private static partial Regex HalfACharacter();

    [GeneratedRegex(@"\\(?:u([0-9a-fA-F]{4})|(.))")]
    private static partial Regex Escape();

    /// <summary>The entry without what its tunnel is opened with. What is no entry has nothing of the kind, and stays as it is.</summary>
    internal static string AsShown(string stored)
    {
        try
        {
            var reader = new Utf8JsonReader(Encoding.UTF8.GetBytes(stored));
            reader.Read();
            if (reader.TokenType != JsonTokenType.StartObject) return stored;
            var shown = Written(ref reader, TunnelSecrets);
            reader.Read(); // nothing may follow it
            return shown;
        }
        catch (JsonException)
        {
            return stored;
        }
    }

    /// <summary>The value that begins here, written as the reference writes one: compact, and in its own letters.</summary>
    private static string Written(ref Utf8JsonReader reader, HashSet<string>? without = null)
    {
        switch (reader.TokenType)
        {
            case JsonTokenType.StartObject:
                // Of a name that is there twice the last value counts, in the place of the first.
                var fields = new OrderedDictionary<string, string>(StringComparer.Ordinal);
                while (reader.Read() && reader.TokenType != JsonTokenType.EndObject)
                {
                    var name = Plain(reader.ValueSpan);
                    reader.Read();
                    fields[name] = Written(ref reader);
                }

                return "{" + string.Join(',', fields.Where(one => without?.Contains(one.Key) != true).Select(one => Quoted(one.Key) + ":" + one.Value)) + "}";
            case JsonTokenType.StartArray:
                var items = new List<string>();
                while (reader.Read() && reader.TokenType != JsonTokenType.EndArray) items.Add(Written(ref reader));
                return "[" + string.Join(',', items) + "]";
            case JsonTokenType.String:
                return Quoted(Plain(reader.ValueSpan));
            case JsonTokenType.Number:
                var digits = Encoding.ASCII.GetString(reader.ValueSpan);
                if (digits.AsSpan().ContainsAny('.', 'e', 'E')) return CanonicalJson.PyFloatRepr(reader.GetDouble());
                return digits == "-0" ? "0" : digits;
            default:
                return Encoding.ASCII.GetString(reader.ValueSpan);
        }
    }

    /// <summary>The text of a string. The parser's own way refuses one with half a character in it.</summary>
    private static string Plain(ReadOnlySpan<byte> raw) => Escape().Replace(
        Encoding.UTF8.GetString(raw),
        one => (one.Groups[1].Success
            ? (char)int.Parse(one.Groups[1].Value, NumberStyles.HexNumber, CultureInfo.InvariantCulture)
            : one.Groups[2].Value[0] switch { 'n' => '\n', 'r' => '\r', 't' => '\t', 'b' => '\b', 'f' => '\f', var same => same }).ToString());

    private static string Quoted(string text) => HalfACharacter().Replace(
        CanonicalJson.Serialize(text, ensureAscii: false), half => string.Create(CultureInfo.InvariantCulture, $"\\u{(int)half.Value[0]:x4}"));
}
