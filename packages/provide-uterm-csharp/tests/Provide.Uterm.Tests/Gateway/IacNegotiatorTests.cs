//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Colors;
using Provide.Uterm.Gateway;

namespace Provide.Uterm.Tests.Gateway;

/// <summary>What the telnet gateway makes of what a client sends, against iac_golden.json.</summary>
public sealed class IacNegotiatorTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("iac_golden.json"))).RootElement;

    private static byte[] Bytes(JsonElement text) => Encoding.Latin1.GetBytes(text.GetString()!);

    private static string? Name(ColorMode? colors) => colors is { } known ? ColorModes.NameOf(known) : null;

    private static Dictionary<string, string> Map(JsonElement map) => map.EnumerateObject().ToDictionary(one => one.Name, one => one.Value.GetString()!);

    [Theory]
    [InlineData(4095, true)]
    [InlineData(4096, false)]
    public void A_split_terminator_returns_to_plain_input_even_after_an_oversize_answer(int characters, bool accepted)
    {
        var negotiator = new IacNegotiator();
        Assert.Empty(negotiator.Feed([255, 250, 24, 0]).Typed);
        Assert.Empty(negotiator.Feed(Enumerable.Repeat((byte)'A', characters).ToArray()).Typed);
        Assert.Empty(negotiator.Feed([255]).Typed);
        Assert.Equal("next"u8.ToArray(), negotiator.Feed([240, .. "next"u8]).Typed);
        Assert.Equal(accepted ? new string('a', characters) : "", negotiator.Term);
    }

    [Fact]
    public void Each_stream_is_read_as_the_reference_reads_it()
    {
        Assert.Equal(Bytes(Golden.GetProperty("start")), IacNegotiator.Questions);
        var rows = Golden.GetProperty("streams").EnumerateArray().ToList();
        Assert.Equal(54, rows.Count);
        foreach (var row in rows)
        {
            var negotiator = new IacNegotiator();
            var stream = Bytes(row.GetProperty("stream"));
            var (reply, typed) = (new List<byte>(), new List<byte>());
            foreach (var chunk in row.GetProperty("chunked").GetBoolean() ? stream.Chunk(1) : [stream])
            {
                var (more, cleaned) = negotiator.Feed(chunk);
                reply.AddRange(more);
                typed.AddRange(cleaned);
            }

            var name = row.GetProperty("name").GetString();
            Assert.True(Bytes(row.GetProperty("cleaned")).SequenceEqual(typed), name);
            Assert.True(Bytes(row.GetProperty("reply")).SequenceEqual(reply), name);
            Assert.Equal((name, row.GetProperty("term").GetString()), (name, negotiator.Term));
            Assert.Equal(Map(row.GetProperty("env")), negotiator.Environment);
            Assert.Equal((name, row.GetProperty("done").GetBoolean()), (name, negotiator.IsDone));
            Assert.Equal((name, row.GetProperty("colormode").GetString()), (name, Name(negotiator.Colors)));
        }
    }

    [Fact]
    public void The_colours_of_a_terminal_are_those_of_the_reference()
    {
        var rows = Golden.GetProperty("colours").EnumerateArray().ToList();
        Assert.Equal(13, rows.Count);
        foreach (var row in rows)
        {
            var known = Map(row.GetProperty("env"));
            var term = row.GetProperty("term").GetString() is { Length: > 0 } said ? said : known.GetValueOrDefault("TERM", "");
            Assert.Equal(row.GetProperty("colormode").GetString(), Name(ColorModes.OfTerminal(term, known.GetValueOrDefault("COLORTERM", ""))));
        }
    }

    /// <summary>The expected values are what <c>_strip_iac</c> of the reference makes of the same bytes.</summary>
    [Theory]
    [InlineData("plain", "plain")]
    [InlineData("a\u00ff\u00ffb", "a\u00ffb")]
    [InlineData("a\u00ff\u00f4b\u00ff\u00f3c\u00ff\u00ecd", "a\u0003b\u0003c\u0004d")]
    [InlineData("a\u00ff\u00fb\u0018b\u00ff\u00f1c", "abc")]
    [InlineData("a\u00ff\u00fa\u0018\u0000x\u00ff\u00f0b", "ab")]
    [InlineData("a\u00ff\u00fa\u0018never ends", "a")]
    [InlineData("a\u00ff", "a")]
    [InlineData("a\u00ff\u00fb", "a")]
    public void A_client_that_is_asked_nothing_types_what_is_no_command(string sent, string typed) =>
        Assert.Equal(typed, Encoding.Latin1.GetString(IacNegotiator.Strip(Encoding.Latin1.GetBytes(sent))));
}
