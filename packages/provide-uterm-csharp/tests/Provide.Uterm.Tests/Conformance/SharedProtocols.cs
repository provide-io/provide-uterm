//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text.Json;
using Provide.Uterm.Client;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Detection;
using Provide.Uterm.Patterns;
using Provide.Uterm.Server;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedProtocols
{
    [Fact]
    public void Queued_tabs()
    {
        foreach (var row in CorpusRows.Load("deckmux_transfer_golden.json").Rows("queues"))
        {
            var raw = "";
            var shown = new List<string>();
            foreach (var chunk in row.Rows("chunks"))
            {
                raw = DeckKeys.Append(raw, chunk.GetString()!);
                shown.Add(DeckKeys.Display(raw));
            }
            row.Same("displays", shown);
            Assert.Equal(row.N("raw_length"), raw.Length);
            Assert.EndsWith(row.S("raw_tail"), raw);
        }
    }

    [Fact]
    public void MCP_lease_tools()
    {
        using var client = new HijackClient("http://127.0.0.1");
        var tools = JsonSerializer.SerializeToElement(new McpToolsTarget(client).ListTools());
        var schemas = CorpusRows.Load("mcpwire_golden.json").Rows("tools")
            .Where(row => row.S("name").StartsWith("hijack_", StringComparison.Ordinal)).ToArray();
        var expected = schemas.Select(row => row.S("name")).ToArray();
        Assert.Equal(expected, tools.Rows("tools").Select(x => x.S("name")));
        static string[] Arguments(JsonElement tool) =>
            tool.GetProperty("inputSchema").GetProperty("properties").EnumerateObject().Select(p => p.Name).ToArray();
        foreach (var (reference, actual) in schemas.Zip(tools.Rows("tools")))
        {
            Assert.True(JsonElement.DeepEquals(reference, actual), reference.S("name"));
            Assert.Equal(Arguments(reference), Arguments(actual));
        }
    }

    [Fact]
    public void Search_offsets()
    {
        foreach (var row in CorpusRows.Load("pysearch_golden.json").Rows("cases"))
        {
            var flags = PatternFlags.Multiline | (row.B("ignore_case") ? PatternFlags.IgnoreCase : PatternFlags.None);
            var regex = BoundedPattern.Compile(row.S("pattern"), BoundedPattern.DefaultMaxLength, flags);
            foreach (var column in new[] { "start", "second_start" })
            {
                var match = regex.Match(row.S("subject"));
                Assert.Equal(row.B("matched"), match.Success);
                if (match.Success)
                {
                    Assert.Equal(row.N(column), match.Index);
                    Assert.Equal(row.S("text"), match.Value);
                }
            }
        }
    }

    [Fact]
    public void Prompt_matches()
    {
        var data = CorpusRows.Load("detector_golden.json");
        var detector = new Detector();
        foreach (var pattern in data.Rows("patterns"))
            detector.AddPattern(ControlChannelCodec.JsonElementToDictionary(pattern));
        foreach (var row in data.Rows("detect"))
        {
            var actual = detector.Detect(ControlChannelCodec.JsonElementToDictionary(row.GetProperty("snapshot")));
            var expected = row.GetProperty("match");
            if (expected.ValueKind == JsonValueKind.Null) Assert.Null(actual);
            else
            {
                Assert.NotNull(actual);
                Assert.Equal(expected.S("prompt_id"), actual.PromptId);
                Assert.Equal(expected.S("input_type"), actual.InputType);
                Assert.Equal(expected.S("eol_pattern"), actual.Match!.EolPattern);
            }
        }
    }

    [Fact]
    public async Task Full_frame_update_request()
    {
        using var sink = new MemoryStream();
        await RfbClient.SendFramebufferUpdateRequestAsync(sink, 65535, 65535, true, default);
        Assert.Equal(CorpusRows.Load("vncrelay_golden.json").Bytes("drive_fbur"), sink.ToArray());
    }

    [Fact]
    public void Zlib_rle_bytes()
    {
        var data = CorpusRows.Load("zlibrle_golden.json");
        var random = data.GetProperty("lcg");
        int[] runs = [1, 2, 3, 4, 5, 257, 258, 259, 260, 7, 128];
        foreach (var row in data.Rows("cases"))
        {
            var kind = row.S("kind");
            var raw = new byte[row.N("size")];
            long state = row.N("seed");
            for (int i = 0, n = 0; kind != "zeros" && i < raw.Length; n++)
            {
                state = (state * random.N("mult") + random.N("add")) % random.GetProperty("mod").GetInt64();
                var value = (byte)(state >> 16);
                var count = kind switch
                {
                    "runs" => runs[n % runs.Length],
                    "noise" => 1,
                    "sparse" => value % 2 == 1 ? value * 4 + 3 : 2,
                    _ => throw new InvalidDataException(kind),
                };
                if (kind == "sparse" && count > 2) value = 0;
                Array.Fill(raw, value, i, Math.Min(count, raw.Length - i));
                i += count;
            }
            var packed = Provide.Uterm.Gui.Png.DeflateZlib(raw);
            Assert.Equal(row.N("length"), packed.Length);
            Assert.Equal(row.S("sha256"), Convert.ToHexStringLower(SHA256.HashData(packed)));
        }
    }
}
