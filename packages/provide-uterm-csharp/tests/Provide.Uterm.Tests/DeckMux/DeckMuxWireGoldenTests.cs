//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.DeckMux;

namespace Provide.Uterm.Tests.DeckMuxServices;

/// <summary>
/// DeckMux frames as wire text, against the verdicts the Python reference gave on
/// the same text. testdata/deckmux/python_golden.json is a copy of the Go port's,
/// written by its gen_python_golden.py; scripts/check_protocol_drift.py holds the
/// two identical.
/// </summary>
public sealed class DeckMuxWireGoldenTests
{
    private static JsonDocument Golden() =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("deckmux", "python_golden.json")));

    /// <summary>Decode one JSON object the way it arrives from a peer.</summary>
    private static Dictionary<string, object?> FromWire(string raw)
    {
        var frame = ControlChannelCodec.EncodeControlFrame(
            new Dictionary<string, object?> { ["f"] = JsonDocument.Parse(raw).RootElement });
        var chunk = Assert.IsType<ControlChunk>(Assert.Single(new ControlFrameDecoder().Feed(frame)));
        return Assert.IsType<Dictionary<string, object?>>(chunk.Control["f"]);
    }

    [Fact]
    public void Identity_frames_get_the_reference_verdict()
    {
        using var golden = Golden();
        foreach (var row in golden.RootElement.GetProperty("identity_wire").EnumerateArray())
        {
            var raw = row.GetProperty("raw").GetString()!;
            var secret = Encoding.UTF8.GetBytes(row.GetProperty("secret").GetString()!);
            var signed = Identity.ParseIdentityFrame(FromWire(raw), secret) is not null;
            var unsigned = Identity.ParseIdentityFrame(FromWire(raw)) is not null;
            Assert.Equal((raw, row.GetProperty("accepted").GetBoolean()), (raw, signed));
            Assert.Equal((raw, row.GetProperty("accepted_unsigned").GetBoolean()), (raw, unsigned));
        }
    }

    [Fact]
    public void Identities_the_reference_signed_verify()
    {
        using var golden = Golden();
        foreach (var row in golden.RootElement.GetProperty("signed_identity").EnumerateArray())
        {
            var secret = Encoding.UTF8.GetBytes(row.GetProperty("secret").GetString()!);
            var frame = FromWire(row.GetProperty("frame").GetRawText());
            Assert.NotNull(Identity.ParseIdentityFrame(frame, secret));
            Assert.Null(Identity.ParseIdentityFrame(frame, "wrong"u8.ToArray()));
        }
    }

    // json.dumps(claims, sort_keys=True, separators=(",", ":")) keeps the ".0" of
    // a float and sorts keys by code point, which UTF-16 order does not.
    public static TheoryData<object?, string> ClaimTexts => new()
    {
        { 3.0, "{\"n\":3.0}" },
        { 3, "{\"n\":3}" },
        { 3L, "{\"n\":3}" },
        { 1e16, "{\"n\":1e+16}" },
        { "\ud83d", "{\"n\":\"\\ud83d\"}" },
        {
            new Dictionary<string, object?> { ["\U0001f600"] = 1, ["\uff01"] = 2, ["ab"] = 3, ["a"] = 4, ["\U0001f601"] = 5 },
            "{\"n\":{\"a\":4,\"ab\":3,\"\\uff01\":2,\"\\ud83d\\ude00\":1,\"\\ud83d\\ude01\":5}}"
        },
    };

    [Theory]
    [MemberData(nameof(ClaimTexts))]
    public void Claims_sign_as_the_reference_prints_them(object? value, string text)
    {
        var secret = "k"u8.ToArray();
        var signature = Convert.ToHexStringLower(HMACSHA256.HashData(secret, Encoding.UTF8.GetBytes("1:x:::" + text)));
        Assert.NotNull(Identity.ParseIdentityFrame(
            new Dictionary<string, object?>
            {
                ["type"] = "identity",
                ["version"] = 1,
                ["subject"] = "x",
                ["claims"] = new Dictionary<string, object?> { ["n"] = value },
                ["signature"] = signature,
            },
            secret));
    }

    // Claims json.dumps could not have printed cannot verify.
    [Fact]
    public void Unencodable_claims_are_rejected() =>
        Assert.Null(Identity.ParseIdentityFrame(
            new Dictionary<string, object?>
            {
                ["type"] = "identity",
                ["version"] = 1,
                ["subject"] = "x",
                ["claims"] = new Dictionary<string, object?> { ["n"] = new object() },
                ["signature"] = "00",
            },
            "k"u8.ToArray()));

    // json.dumps(json.loads(literal)).
    [Theory]
    [InlineData("-0", "0")]
    [InlineData("-0.0", "-0.0")]
    [InlineData("1e400", "Infinity")]
    [InlineData("-1e400", "-Infinity")]
    [InlineData("1E3", "1000.0")]
    [InlineData("123456789012345678901234567890", "123456789012345678901234567890")]
    public void Number_literals_print_as_the_reference_prints_them(string literal, string expected)
    {
        Assert.Equal(expected, CanonicalJson.Serialize(JsonDocument.Parse(literal).RootElement));
        Assert.Equal($"{{\"n\":{expected}}}", CanonicalJson.Serialize(FromWire($"{{\"n\": {literal}}}")));
    }
}
