//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Ansi;
using FileIoHelper = Provide.Uterm.FileIo.FileIo;

namespace Provide.Uterm.Tests;

/// <summary>
/// load_palette against testdata/fileio_golden.json, a copy of the TypeScript
/// corpus gen_fileio_golden.py records: the palette a file loads as and the
/// escape sequence it upgrades to, or the error that refuses it.
/// </summary>
public sealed class FileIoPaletteGoldenTests : IDisposable
{
    private readonly string _dir = Directory.CreateTempSubdirectory("uterm-palette-").FullName;

    public void Dispose() => Directory.Delete(_dir, recursive: true);

    [Fact]
    public void Palettes_load_as_the_reference_loads_them()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("fileio_golden.json")));
        var rows = golden.RootElement.GetProperty("palette").EnumerateArray().ToList();
        Assert.Equal(19, rows.Count);
        var path = Path.Combine(_dir, "palette.json");
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            File.WriteAllText(path, row.GetProperty("text").GetString());
            if (row.GetProperty("error").GetString() is { } message)
            {
                var error = Assert.Throws<FormatException>(() => FileIoHelper.LoadPalette(path));
                Assert.Equal((name, message), (name, error.Message));
                continue;
            }

            var palette = FileIoHelper.LoadPalette(path);
            Assert.Equal(row.GetProperty("palette").EnumerateArray().Select(v => v.GetInt32()), palette);
            Assert.Equal(
                (name, row.GetProperty("sgr").GetString()),
                (name, Upgrade.UpgradeTo256("\u001b[30m\u001b[31m", palette)));
        }
    }
}
