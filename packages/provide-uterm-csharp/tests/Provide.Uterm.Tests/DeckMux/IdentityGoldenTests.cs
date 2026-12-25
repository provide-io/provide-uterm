//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.DeckMux;

namespace Provide.Uterm.Tests.DeckMuxServices;

/// <summary>
/// Identity frames against testdata/deckmux_identity_golden.json, a copy of the
/// TypeScript corpus its gen_deckmux_identity_golden.py records from Python.
/// </summary>
public sealed class IdentityGoldenTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("deckmux_identity_golden.json"))).RootElement;

    private static byte[] Secret => Encoding.UTF8.GetBytes(Golden.GetProperty("secret").GetString()!);

    private static Dictionary<string, object?> Frame(JsonElement row) =>
        ControlChannelCodec.JsonElementToDictionary(row);

    private static Dictionary<string, object?> SignedFrame(string name) =>
        Frame(Golden.GetProperty("signed").EnumerateArray()
            .Single(row => row.GetProperty("name").GetString() == name).GetProperty("frame"));

    [Theory]
    [InlineData("unsigned", 22)]
    [InlineData("signed", 25)]
    public void Frames_parse_as_the_reference_parses_them(string family, int count)
    {
        var rows = Golden.GetProperty(family).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var secret = row.GetProperty("secret").GetString();
            var identity = Identity.ParseIdentityFrame(
                Frame(row.GetProperty("frame")), secret is null ? null : Encoding.UTF8.GetBytes(secret));
            Assert.Equal((name, row.GetProperty("accepted").GetBoolean()), (name, identity is not null));
            if (identity is not null)
            {
                Assert.Equal((name, row.GetProperty("subject").GetString()), (name, identity.Subject));
                Assert.Equal((name, row.GetProperty("fingerprint").GetString()), (name, identity.Fingerprint));
                Assert.Equal(
                    (name, CanonicalJson.Serialize(row.GetProperty("claims"))),
                    (name, CanonicalJson.Serialize(identity.Claims)));
            }
        }
    }

    [Fact]
    public void Wire_frames_get_the_reference_verdict()
    {
        var rows = Golden.GetProperty("wire").EnumerateArray().ToList();
        Assert.Equal(37, rows.Count);
        foreach (var row in rows)
        {
            var raw = row.GetProperty("raw").GetString()!;
            var frame = Frame(JsonDocument.Parse(raw).RootElement);
            Assert.Equal(
                (raw, row.GetProperty("accepted").GetBoolean()),
                (raw, Identity.ParseIdentityFrame(frame, Secret) is not null));
            Assert.Equal(
                (raw, row.GetProperty("accepted_unsigned").GetBoolean()),
                (raw, Identity.ParseIdentityFrame(frame) is not null));
        }
    }

    [Fact]
    public void Signed_text_is_the_reference_json_array()
    {
        var claims = new Dictionary<string, object?> { ["role"] = "operator", ["display_name"] = "Alice" };
        Assert.Equal(
            Golden.GetProperty("canonical_example").GetString(),
            Encoding.ASCII.GetString(Builders.IdentitySignaturePayload(1, "sre:alice", "SHA256:abc", "ssh", claims)));
        Assert.Equal(
            Golden.GetProperty("unsorted_claims_signature").GetString(),
            Builders.MakeIdentity("sre:alice", claims, true, "SHA256:abc", "ssh", Secret)["signature"]);
    }

    // The worked example of docs/protocol-matrix.md.
    [Fact]
    public void Documented_example_signs_as_documented()
    {
        var claims = new Dictionary<string, object?> { ["role"] = "oncall", ["n"] = 3.0, ["name"] = "José" };
        Assert.Equal(
            """[1,"sre:alice","SHA256:abc","ssh",{"n":3.0,"name":"Jos\u00e9","role":"oncall"}]""",
            Encoding.ASCII.GetString(Builders.IdentitySignaturePayload(1, "sre:alice", "SHA256:abc", "ssh", claims)));
        Assert.Equal(
            "4910bb1a06bc70bfcfb782093f4a1fec90ac2995e2dec4a70df0806935755776", // pragma: allowlist secret
            Builders.MakeIdentity("sre:alice", claims, true, "SHA256:abc", "ssh", "proxy-secret"u8.ToArray())["signature"]);
    }

    [Fact]
    public void Every_printable_and_escaped_character_signs_as_json_dumps_writes_it()
    {
        Assert.Equal(
            """[true,"\"\\\b\f\n\r\t/<>&+'\u007f\u0000","\ud83d\ude00\u2028","\ud800",{}]""",
            Encoding.ASCII.GetString(Builders.IdentitySignaturePayload(
                true, "\"\\\b\f\n\r\t/<>&+'\u007f\0", "\U0001f600\u2028", "\ud800", new Dictionary<string, object?>())));
    }

    // Nothing a peer sends may throw out of the parser.
    public static TheoryData<string, object?> HostileValues => new()
    {
        { "signature", "é" },
        { "signature", new string('é', 32) },
        { "signature", "\ud800" },
        { "signature", new List<object?> { "x" } },
        { "version", new List<object?> { 1L } },
        { "version", new Dictionary<string, object?>() },
        { "version", new List<object?>() },
        { "subject", new List<object?> { "sre:alice" } },
        { "fingerprint", 5L },
        { "transport", new Dictionary<string, object?>() },
        { "claims", new List<object?> { "role" } },
        { "type", new List<object?>() },
    };

    [Theory]
    [MemberData(nameof(HostileValues))]
    public void Hostile_field_is_no_identity(string field, object? value)
    {
        var frame = SignedFrame("a correctly signed frame");
        Assert.NotNull(Identity.ParseIdentityFrame(frame, Secret));
        frame[field] = value;
        Assert.Null(Identity.ParseIdentityFrame(frame, Secret));
    }

    [Theory]
    [InlineData("""{"type":"identity","version":1,"subject":"\ud800"}""")]
    [InlineData("""{"type":"identity","version":1,"subject":"x","claims":{"\udc00":1}}""")]
    [InlineData("""{"type":"identity","version":1,"subject":"x","claims":{"a":["\ud800x"]}}""")]
    public void Lone_surrogate_escape_is_a_rejected_frame(string payload)
    {
        var decoder = new ControlFrameDecoder();
        var error = Assert.Throws<ProtocolException>(
            () => decoder.Feed($"\u0010\u0002{payload.Length:x8}:{payload}"));
        Assert.Equal("invalid control json", error.Message);
    }

    [Fact]
    public void Presence_and_principal_derive_as_the_reference_derives_them()
    {
        var rows = Golden.GetProperty("presence").EnumerateArray().ToList();
        Assert.Equal(19, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var identity = new ResolvedIdentity
            {
                Subject = row.GetProperty("subject").GetString()!,
                Claims = Frame(row.GetProperty("claims")),
            };
            var expected = row.GetProperty("presence");
            var presence = Identity.PresenceFromIdentity(
                identity, "conn-7", role: row.GetProperty("role_argument").GetString()!);
            Assert.Equal((name, expected.GetProperty("user_id").GetString()), (name, presence.UserId));
            Assert.Equal((name, expected.GetProperty("name").GetString()), (name, presence.Name));
            Assert.Equal((name, expected.GetProperty("color").GetString()), (name, presence.Color));
            Assert.Equal((name, expected.GetProperty("role").GetString()), (name, presence.Role));
            Assert.Equal((name, expected.GetProperty("initials").GetString()), (name, presence.Initials));

            var principal = Identity.IdentityAsPrincipal(identity);
            Assert.Equal((name, row.GetProperty("principal_subject_id").GetString()), (name, principal.SubjectId));
            Assert.Equal((name, row.GetProperty("principal_display_name").GetString()), (name, principal.DisplayName));
        }
    }

    [Fact]
    public void Colours_avoid_the_taken_ones_as_the_reference_does()
    {
        foreach (var row in Golden.GetProperty("taken_colors").EnumerateArray())
        {
            var name = row.GetProperty("name").GetString();
            var claims = name == "a claimed colour ignores what is taken"
                ? new Dictionary<string, object?> { ["color"] = "#123456" }
                : [];
            var taken = row.GetProperty("taken").EnumerateArray().Select(c => c.GetString()!).ToHashSet();
            var identity = new ResolvedIdentity { Subject = "sre:alice", Claims = claims };
            var presence = Identity.PresenceFromIdentity(identity, "conn-7", taken);
            Assert.Equal((name, row.GetProperty("color").GetString()), (name, presence.Color));
            Assert.Equal("", presence.Role);
        }
    }
}
