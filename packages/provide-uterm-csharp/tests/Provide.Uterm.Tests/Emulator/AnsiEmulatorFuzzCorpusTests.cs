//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Ansi;
using Provide.Uterm.Emulator;

namespace Provide.Uterm.Tests.Emulator;

/// <summary>
/// Replays conformance/fuzz/ansi_emulator_fuzz.json, the cross-language corpus
/// for the ANSI transforms and the emulator, read from the repository root (see
/// conformance/fuzz/README.md, which is the contract).
/// </summary>
public sealed class AnsiEmulatorFuzzCorpusTests
{
    private static readonly Lazy<JsonElement> Corpus = new(() =>
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(dir.FullName, "conformance", "fuzz", "ansi_emulator_fuzz.json")))
        {
            dir = dir.Parent ?? throw new FileNotFoundException("ansi_emulator_fuzz.json not found above the test binary");
        }

        var path = Path.Combine(dir.FullName, "conformance", "fuzz", "ansi_emulator_fuzz.json");
        return JsonDocument.Parse(File.ReadAllText(path)).RootElement;
    });

    private static List<JsonElement> Family(string name)
    {
        var rows = Corpus.Value.GetProperty(name).EnumerateArray().ToList();
        Assert.Equal(Corpus.Value.GetProperty("counts").GetProperty(name).GetInt32(), rows.Count);
        return rows;
    }

    private static string Text(JsonElement el) => Encoding.UTF8.GetString(el.GetBytesFromBase64());

    [Fact]
    public void Corpus_is_the_one_this_replay_understands()
    {
        Assert.Equal("provide-uterm/ansi-emulator-fuzz/1", Corpus.Value.GetProperty("schema").GetString());
        Assert.Equal(41, Corpus.Value.GetProperty("counts").GetProperty("hostile").GetInt32());
    }

    [Theory]
    [InlineData("normalize")]
    [InlineData("upgrade_256")]
    [InlineData("upgrade_truecolor")]
    public void Colour_transforms_match_the_reference(string family)
    {
        Func<string, string> transform = family switch
        {
            "normalize" => ColorDialectRegistry.NormalizeColors,
            "upgrade_256" => text => Upgrade.UpgradeTo256(text),
            _ => text => Upgrade.UpgradeToTruecolor(text),
        };
        foreach (var row in Family(family))
        {
            var id = row.GetProperty("id").GetString();
            Assert.Equal((id, Text(row.GetProperty("out_b64"))), (id, transform(Text(row.GetProperty("in_b64")))));
        }
    }

    [Theory]
    [InlineData("emulator")]
    [InlineData("hostile")]
    [InlineData("regressions")]
    public void Emulator_snapshots_match_the_reference(string family)
    {
        var failures = new List<string>();
        foreach (var row in Family(family))
        {
            var id = row.GetProperty("id").GetString();
            var encoding = row.TryGetProperty("receive_encoding", out var name) && name.GetString() == "utf-8"
                ? ReceiveEncoding.Utf8
                : ReceiveEncoding.Cp437;
            Assert.Equal(family == "hostile", encoding == ReceiveEncoding.Utf8);
            var chunks = row.GetProperty("chunks_b64").EnumerateArray().Select(c => c.GetBytesFromBase64()).ToList();
            Compare($"{id} chunked", row.GetProperty("chunked"), Drive(chunks, encoding), failures);
            Compare($"{id} single", row.GetProperty("single"), Drive([[.. chunks.SelectMany(c => c)]], encoding), failures);
        }

        Assert.True(failures.Count == 0, $"{failures.Count} differ:\n{string.Join('\n', failures.Take(20))}");
    }

    private static TerminalEmulator Drive(List<byte[]> chunks, ReceiveEncoding encoding)
    {
        var geometry = Corpus.Value.GetProperty("geometry");
        var emulator = new TerminalEmulator(
            geometry.GetProperty("cols").GetInt32(), geometry.GetProperty("rows").GetInt32(), encoding: encoding);
        foreach (var chunk in chunks)
        {
            emulator.Process(chunk);
        }

        return emulator;
    }

    private static void Compare(string id, JsonElement want, TerminalEmulator emulator, List<string> failures)
    {
        var snapshot = emulator.GetSnapshot();
        var cursor = want.GetProperty("cursor");
        void Check<T>(string field, T expected, T actual)
        {
            if (!EqualityComparer<T>.Default.Equals(expected, actual))
            {
                failures.Add($"{id} {field}: want {JsonSerializer.Serialize(expected)} got {JsonSerializer.Serialize(actual)}");
            }
        }

        Check("screen", Text(want.GetProperty("screen_b64")), snapshot.Screen);
        Check("x", cursor.GetProperty("x").GetInt32(), snapshot.Cursor.X);
        Check("y", cursor.GetProperty("y").GetInt32(), snapshot.Cursor.Y);
        Check("cols", want.GetProperty("cols").GetInt32(), snapshot.Cols);
        Check("rows", want.GetProperty("rows").GetInt32(), snapshot.Rows);
        Check("cursor_at_end", want.GetProperty("cursor_at_end").GetBoolean(), snapshot.CursorAtEnd);
        Check("has_trailing_space", want.GetProperty("has_trailing_space").GetBoolean(), snapshot.HasTrailingSpace);
        Check("ansi_screen", Text(want.GetProperty("ansi_screen_b64")), emulator.AnsiScreen());
    }
}
