//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Tests.CtrlMsg;

/// <summary>
/// The control-message builders against what the Python builders returned:
/// testdata/ctrlmsg_golden.json (the TypeScript corpus) and
/// testdata/ctrlmsg/builder_golden.json (the Go one).
/// </summary>
public sealed class CtrlMsgGoldenTests
{
    private static JsonElement Load(params string[] parts) =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo(parts))).RootElement;

    private static IEnumerable<JsonElement> Rows(string family)
    {
        var rows = Load("ctrlmsg_golden.json").GetProperty(family).EnumerateArray().ToList();
        Assert.NotEmpty(rows);
        return rows;
    }

    private static Dictionary<string, object?> Dict(JsonElement el) => ControlChannelCodec.JsonElementToDictionary(el);

    private static List<IReadOnlyDictionary<string, object?>> Entries(JsonElement list) =>
        [.. list.EnumerateArray().Select(Dict)];

    private static void SameFrame(JsonElement expected, Dictionary<string, object?> actual) =>
        Assert.Equal(CanonicalJson.Serialize(expected), CanonicalJson.Serialize(actual));

    private static Dictionary<string, object?> Identity(JsonElement row, byte[]? secret)
    {
        var claims = row.GetProperty("claims");
        var hasClaims = claims.ValueKind == JsonValueKind.Object;
        return Builders.MakeIdentity(
            row.GetProperty("subject").GetString()!,
            hasClaims ? Dict(claims) : null,
            hasClaims,
            row.GetProperty("fingerprint").GetString() ?? "",
            row.GetProperty("transport").GetString() ?? "ssh",
            secret);
    }

    [Fact]
    public void Identity_frames_match_the_reference()
    {
        var rows = Rows("identity").ToList();
        Assert.Equal(29, rows.Count);
        foreach (var row in rows)
        {
            var secret = row.GetProperty("secret").GetString();
            SameFrame(row.GetProperty("frame"), Identity(row, secret is null ? null : Encoding.UTF8.GetBytes(secret)));
        }
    }

    [Fact]
    public void Token_frames_match_the_reference()
    {
        static int? Player(JsonElement row) =>
            row.GetProperty("player_id") is { ValueKind: JsonValueKind.Number } id ? id.GetInt32() : null;

        foreach (var row in Rows("session_token"))
        {
            SameFrame(row.GetProperty("frame"), Builders.MakeSessionToken(row.GetProperty("token").GetString()!, Player(row)));
        }

        foreach (var row in Rows("resume"))
        {
            SameFrame(row.GetProperty("frame"), Builders.MakeResume(row.GetProperty("token").GetString()!, Player(row)));
        }

        foreach (var row in Rows("resume_failed"))
        {
            var reason = row.GetProperty("reason").GetString();
            SameFrame(row.GetProperty("frame"), Builders.MakeResumeFailed(reason, reason is not null));
        }
    }

    [Fact]
    public void Presence_updates_match_the_reference()
    {
        foreach (var row in Rows("presence_update"))
        {
            SameFrame(
                row.GetProperty("frame"),
                Builders.MakePresenceUpdate(row.GetProperty("user_id").GetString()!, Dict(row.GetProperty("fields"))));
        }
    }

    [Fact]
    public void Link_patterns_match_the_reference()
    {
        foreach (var row in Rows("link_patterns"))
        {
            SameFrame(row.GetProperty("frame"), Builders.MakeLinkPatterns(Entries(row.GetProperty("entries"))));
        }

        foreach (var row in Rows("link_pattern_rejects"))
        {
            var error = Assert.Throws<ArgumentException>(
                () => Builders.MakeLinkPatterns(Entries(row.GetProperty("entries"))));
            Assert.StartsWith(row.GetProperty("error_prefix").GetString()!, error.Message, StringComparison.Ordinal);
        }
    }

    // The secrets gen_builder_golden.py signs with; every other row is unsigned.
    private static readonly Dictionary<string, byte[]> BuilderSecrets = new()
    {
        ["identity_signed"] = "proxy-secret"u8.ToArray(),
        ["identity_signed_no_claims"] = "proxy-secret"u8.ToArray(),
        ["identity_empty_claims_signed"] = "k"u8.ToArray(),
        ["identity_unicode_claims"] = "s"u8.ToArray(),
    };

    [Fact]
    public void Builder_frames_match_the_go_corpus()
    {
        foreach (var entry in Load("ctrlmsg", "builder_golden.json").EnumerateObject())
        {
            var frame = Dict(entry.Value);
            string Text(string key) => (string)frame[key]!;
            var player = frame.GetValueOrDefault("player_id") is long id ? (int?)id : null;
            var actual = Text("type") switch
            {
                "identity" => Builders.MakeIdentity(
                    Text("subject"),
                    frame.GetValueOrDefault("claims") as Dictionary<string, object?>,
                    frame.ContainsKey("claims"),
                    Text("fingerprint"),
                    Text("transport"),
                    BuilderSecrets.GetValueOrDefault(entry.Name)),
                "link_patterns" => Builders.MakeLinkPatterns(Entries(entry.Value.GetProperty("patterns"))),
                "presence_update" => Builders.MakePresenceUpdate(
                    Text("user_id"),
                    frame.Where(kv => kv.Key is not ("type" or "user_id")).ToDictionary()),
                "resume" => Builders.MakeResume(Text("token"), player),
                "resume_ok" => Builders.MakeResumeOk(),
                "resume_failed" => Builders.MakeResumeFailed(
                    frame.GetValueOrDefault("reason") as string, frame.ContainsKey("reason")),
                _ => Builders.MakeSessionToken(Text("token"), player),
            };
            Assert.Equal((entry.Name, CanonicalJson.Serialize(frame)), (entry.Name, CanonicalJson.Serialize(actual)));
        }
    }
}
