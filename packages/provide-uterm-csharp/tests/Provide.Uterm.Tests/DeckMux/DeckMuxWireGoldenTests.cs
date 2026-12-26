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

    /// <summary>
    /// The values of one JSON object as a control frame's payload gives them, though
    /// a frame holding a number that is not finite gets no further than its decoder.
    /// </summary>
    private static Dictionary<string, object?> FromWire(string raw) =>
        ControlChannelCodec.JsonElementToDictionary(JsonDocument.Parse(raw).RootElement);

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
        var signature = Convert.ToHexStringLower(HMACSHA256.HashData(secret, Encoding.UTF8.GetBytes($"[1,\"x\",\"\",\"\",{text}]")));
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

    [Fact]
    public void Wire_values_print_as_the_reference_prints_them()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("pyjson_golden.json")));
        foreach (var row in golden.RootElement.GetProperty("wire").EnumerateArray())
        {
            var raw = row.GetProperty("raw").GetString()!;
            var canonical = row.GetProperty("canonical").GetString()!;
            Assert.Equal((raw, $"{{\"v\":{canonical}}}"), (raw, CanonicalJson.Serialize(FromWire($"{{\"v\": {raw}}}"))));
        }
    }

    private sealed class RecordingBroadcaster : IDeckMuxBroadcaster
    {
        public List<string> Sent { get; } = [];

        // Encode at once, as the hub does: what matters is the text on the wire.
        public Task BroadcastAsync(string workerId, Dictionary<string, object?> msg, CancellationToken ct = default)
        {
            Sent.Add(ControlChannelCodec.EncodeControlFrame(msg));
            return Task.CompletedTask;
        }
    }

    /// <summary>The frame one browser's update puts on the wire, or null for none.</summary>
    private static async Task<string?> UpdateFrame(string raw)
    {
        var hub = new RecordingBroadcaster();
        var service = new DeckMuxPresence(hub);
        var ws = new object();
        await service.OnBrowserConnectAsync("w", ws, "operator");
        await service.HandleMessageAsync("w", ws, FromWire(raw));
        return hub.Sent.Count == 0 ? null : Assert.Single(hub.Sent);
    }

    /// <summary>The broadcast one browser's update causes, or null for none.</summary>
    private static async Task<JsonElement?> Update(string raw) =>
        await UpdateFrame(raw) is { } text ? JsonDocument.Parse(text[text.IndexOf('{')..]).RootElement : null;

    // Number literals included, so 3.0 must not come back as 3.
    [Fact]
    public async Task Presence_updates_are_rebroadcast_as_the_reference_does()
    {
        string[] fields = ["scroll_line", "scroll_range", "total_lines", "selection", "pin", "typing", "cols", "rows"];
        using var golden = Golden();
        foreach (var row in golden.RootElement.GetProperty("presence_update_wire").EnumerateArray())
        {
            var raw = row.GetProperty("raw").GetString()!;
            var expected = row.GetProperty("broadcast");
            var actual = await Update(raw);

            Assert.Equal((raw, expected.ValueKind == JsonValueKind.Null), (raw, actual is null));
            if (actual is { } message)
            {
                Assert.All(fields, field => Assert.Equal(
                    (raw, field, CanonicalJson.Serialize(expected.GetProperty(field))),
                    (raw, field, CanonicalJson.Serialize(message.GetProperty(field)))));
            }
        }
    }

    [Fact]
    public async Task Presence_updates_the_typescript_corpus_records_are_rebroadcast_alike()
    {
        string[] fields = ["scroll_line", "scroll_range", "total_lines", "selection", "pin", "typing", "cols", "rows"];
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("deckmux_service_golden.json")));
        var rows = golden.RootElement.GetProperty("update_wire").EnumerateArray().ToList();
        Assert.Equal(26, rows.Count);
        foreach (var row in rows)
        {
            var raw = row.GetProperty("raw").GetString()!;
            var broadcast = row.GetProperty("broadcast");
            var actual = await Update(raw);
            Assert.Equal((raw, broadcast.GetArrayLength() == 0), (raw, actual is null));
            if (actual is { } message)
            {
                var expected = broadcast[0].GetProperty("msg");
                Assert.All(fields, field => Assert.Equal(
                    (raw, field, CanonicalJson.Serialize(expected.GetProperty(field))),
                    (raw, field, CanonicalJson.Serialize(message.GetProperty(field)))));
            }
        }
    }

    /// <summary>
    /// This port keeps no queue of keystrokes, so of the corpus' queue only this holds
    /// here: keys that are no text are told to nobody, and the browser stays.
    /// </summary>
    [Fact]
    public async Task Queued_keys_that_are_no_text_are_told_to_nobody()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("deckmux_service_golden.json")));
        var rows = golden.RootElement.GetProperty("queue").GetProperty("broadcast_on_no_text").EnumerateArray().ToList();
        Assert.Equal(8, rows.Count);
        var hub = new RecordingBroadcaster();
        var service = new DeckMuxPresence(hub);
        var ws = new object();
        await service.OnBrowserConnectAsync("w", ws, "operator");
        foreach (var row in rows)
        {
            await service.HandleMessageAsync("w", ws, FromWire($"{{\"type\": \"queued_input\", \"keys\": {row.GetProperty("keys").GetRawText()}}}"));
            Assert.Empty(hub.Sent);
        }

        Assert.Equal(1, service.GetStore("w")!.Count);
    }

    // Compared as text, because what matters is how each number is written.
    [Fact]
    public async Task Number_literals_survive_a_presence_update()
    {
        string[] fields = ["scroll_line", "scroll_range", "selection", "pin", "typing"];
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("deckmux_service_golden.json")));
        foreach (var row in golden.RootElement.GetProperty("update_numbers").EnumerateArray())
        {
            var raw = row.GetProperty("raw").GetString()!;
            var sent = row.GetProperty("sent");
            var actual = await UpdateFrame(raw);
            Assert.Equal((raw, sent.GetArrayLength() == 0), (raw, actual is null));
            if (actual is not null)
            {
                var expected = sent[0].GetString()!;
                Assert.All(fields, field => Assert.Equal((raw, FieldText(expected, field)), (raw, FieldText(actual, field))));
            }
        }
    }

    /// <summary>A field of a presence frame as written, up to the field that follows it.</summary>
    private static string FieldText(string frame, string field)
    {
        string[] order = ["scroll_line", "scroll_range", "total_lines", "selection", "pin", "typing", "queued_keys"];
        var start = frame.IndexOf($"\"{field}\":", StringComparison.Ordinal);
        var end = frame.IndexOf($",\"{order[Array.IndexOf(order, field) + 1]}\":", start, StringComparison.Ordinal);
        return frame[start..end];
    }

    // selection and pin are held to 2048 characters of json.dumps, measured with
    // its ", " and ": " separators and ASCII escapes.
    [Fact]
    public async Task Selection_and_pin_size_is_measured_as_the_reference_does()
    {
        using var golden = Golden();
        foreach (var row in golden.RootElement.GetProperty("presence_dicts").EnumerateArray())
        {
            var raw = row.GetProperty("raw").GetString()!;
            foreach (var field in new[] { "selection", "pin" })
            {
                var message = await Update($"{{\"type\": \"presence_update\", \"{field}\": {raw}}}");
                Assert.Equal(
                    (row.GetProperty("size").GetInt32(), row.GetProperty("accepted").GetBoolean()),
                    (row.GetProperty("size").GetInt32(), message is not null));
            }
        }
    }

    [Theory]
    [InlineData(16, true)]
    [InlineData(17, false)]
    public async Task Selection_key_count_is_capped(int keys, bool accepted)
    {
        var value = "{" + string.Join(",", Enumerable.Range(0, keys).Select(i => $"\"k{i}\":0")) + "}";
        Assert.Equal(accepted, await Update($"{{\"type\": \"presence_update\", \"selection\": {value}}}") is not null);
    }

    // Python checks only selection and pin. Every field is stored and sent to
    // each viewer the same way, so all are held to the same cap, as in Go.
    [Theory]
    [InlineData("scroll_line")]
    [InlineData("scroll_range")]
    [InlineData("total_lines")]
    [InlineData("typing")]
    [InlineData("cols")]
    [InlineData("rows")]
    public async Task Every_field_is_size_capped(string field)
    {
        string Raw(int length) => $"{{\"type\": \"presence_update\", \"{field}\": \"{new string('x', length)}\"}}";
        Assert.NotNull(await Update(Raw(2046)));
        Assert.Null(await Update(Raw(2047)));
    }

    [Fact]
    public void Refused_update_leaves_the_user_untouched()
    {
        var store = new PresenceStore();
        store.Add("u1", "U", "#fff", "viewer", "UU");
        object?[] refused = [null, new object(), 5, 1.5, true];
        foreach (var range in refused)
        {
            var (user, ok) = store.Update("u1", new Dictionary<string, object?> { ["scroll_line"] = 9, ["scroll_range"] = range });
            Assert.False(ok);
            Assert.Null(user);
        }

        foreach (var number in new[] { double.NaN, double.PositiveInfinity, double.NegativeInfinity })
        {
            Assert.False(store.Update("u1", new Dictionary<string, object?> { ["cols"] = 9, ["scroll_line"] = number }).Ok);
        }

        Assert.True(store.TryGet("u1", out var stored));
        Assert.Equal(0, stored!.ToDict()["scroll_line"]);
        Assert.Equal(0, stored.ToDict()["cols"]);
    }
}
