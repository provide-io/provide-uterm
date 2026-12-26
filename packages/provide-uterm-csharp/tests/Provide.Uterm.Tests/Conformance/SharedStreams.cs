//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Ansi;
using Provide.Uterm.Emulator;
using Provide.Uterm.Recording;
using Provide.Uterm.Render;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Tests.Conformance;

public sealed class SharedStreams
{
    [Fact]
    public void Color_tables()
    {
        var data = CorpusRows.Load("palette_golden.json");
        var names = CorpusRows.Load("segments_golden.json").GetProperty("color_names").Deserialize<string[]>()!;
        // C# has its own first 16 RGB values for ANSI upgrade. SGR indices are standard.
        for (var i = 0; i < 16; i++)
        {
            var name = (i >= 8 ? "bright" : "") + names[i % 8];
            var pair = data.GetProperty("round_trip_16")[i];
            Assert.Equal(pair[0].GetInt32(), Assert.Single(RenderBuffer.ColorSgr(name, true)));
            Assert.Equal(pair[1].GetInt32(), Assert.Single(RenderBuffer.ColorSgr(name, false)));
        }
        for (var i = 16; i < 256; i++)
        {
            var rgb = AnsiConstants.Color256ToRgb(i);
            Assert.Equal(data.GetProperty("xterm256")[i].Deserialize<int[]>(), new[] { rgb.R, rgb.G, rgb.B });
        }
    }

    [Fact]
    public void Terminal_snapshots()
    {
        foreach (var row in CorpusRows.Load("emulator_golden.json").Rows("cases"))
        {
            var terminal = new TerminalEmulator(row.N("cols"), row.N("rows"));
            foreach (var chunk in row.GetProperty("chunks").EnumerateArray())
                terminal.Process(Encoding.UTF8.GetBytes(chunk.GetString()!));
            var actual = terminal.GetSnapshot();
            var expected = row.GetProperty("snapshot");
            Assert.Equal(expected.S("screen"), actual.Screen);
            Assert.Equal(expected.N("rows"), actual.Rows);
            Assert.Equal(expected.N("cols"), actual.Cols);
            Assert.Equal(expected.GetProperty("cursor").N("x"), actual.Cursor.X);
            Assert.Equal(expected.GetProperty("cursor").N("y"), actual.Cursor.Y);
            Assert.Equal(expected.S("screen_hash"), actual.ScreenHash);
        }
    }

    [Fact]
    public async Task Filter_gates_every_rfb_input_kind()
    {
        var data = CorpusRows.Load("rfbfilter_golden.json");
        Assert.Equal(data.N("max_cut_text"), RfbInputFilter.MaxCutText);
        foreach (var row in data.Rows("streams"))
        foreach (var mode in new[] { "allowed", "refused", "no_checker" })
        {
            using var src = new MemoryStream([.. data.Bytes("handshake"), .. row.Bytes("body")]);
            using var dst = new MemoryStream();
            await RfbInputFilter.FilterClientInputAsync(dst, src,
                mode == "no_checker" ? null : (_, _, _, _) => mode == "allowed", "s", "l", "p", "r");
            Assert.Equal(row.GetProperty(mode).Bytes("out"), dst.ToArray());
        }
    }

    [Fact]
    public async Task Recording_queries()
    {
        var data = CorpusRows.Load("recording_golden.json");
        var dir = Directory.CreateTempSubdirectory();
        try
        {
            using var file = new LocalFileStore(dir.FullName);
            foreach (var store in new IRecordingStore[] { new InMemoryStore(), file })
            {
                await store.StartSessionAsync("s1", new Dictionary<string, object?> { ["kind"] = "corpus" });
                await store.AppendEventsAsync("s1", data.Rows("events")
                    .Select(e => new Event(Provide.Uterm.ControlChannel.ControlChannelCodec.JsonElementToDictionary(e))).ToArray());
                foreach (var row in data.Rows("queries"))
                {
                    var query = new Query
                    {
                        Event = row.S("event") ?? "", Limit = row.N("limit"),
                        Offset = row.GetProperty("offset").Deserialize<int?>(),
                    };
                    var items = await store.GetEntriesAsync("s1", query);
                    var normalized = items.Select(item =>
                    {
                        var copy = new Event(item);
                        if (copy["event"]?.ToString() == "log_start") copy.Remove("ts");
                        return copy;
                    });
                    row.Same(store == file ? "file" : "memory", normalized);
                }
                await store.EndSessionAsync("s1");
            }
        }
        finally { dir.Delete(true); }
    }
}
