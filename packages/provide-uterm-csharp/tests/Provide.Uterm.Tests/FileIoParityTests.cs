//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using FileIoHelper = Provide.Uterm.FileIo.FileIo;

namespace Provide.Uterm.Tests;

/// <summary>
/// File helpers against provide.uterm.file_io. Expected values are what the
/// Python functions return for the same bytes, as in the Go port's fileio tests.
/// </summary>
public sealed class FileIoParityTests : IDisposable
{
    private readonly string _dir = Directory.CreateTempSubdirectory("uterm-fileio-").FullName;

    public void Dispose() => Directory.Delete(_dir, recursive: true);

    private string Write(byte[] content)
    {
        var path = Path.Combine(_dir, "f");
        File.WriteAllBytes(path, content);
        return path;
    }

    // load_txt reads in text mode: universal newlines, and a BOM is kept.
    [Theory]
    [InlineData("a\r\nb\rc\n\r\n\r\rx", "a\nb\nc\n\n\n\nx")]
    [InlineData("\ufeffhi", "\ufeffhi")]
    [InlineData("\ufffd", "\ufffd")]
    [InlineData("", "")]
    public void LoadTxt_uses_universal_newlines(string content, string expected) =>
        Assert.Equal(expected, FileIoHelper.LoadTxt(Write(Encoding.UTF8.GetBytes(content))));

    // Inputs load_txt raises UnicodeDecodeError on. The last is UTF-16 with a
    // BOM, which File.ReadAllText would have detected and decoded.
    [Theory]
    [InlineData("ff")]
    [InlineData("eda080")]
    [InlineData("c080")]
    [InlineData("616263e282")]
    [InlineData("fffe6100")]
    public void LoadTxt_rejects_invalid_utf8(string hex)
    {
        var path = Write(Convert.FromHexString(hex));
        Assert.Throws<DecoderFallbackException>(() => FileIoHelper.LoadTxt(path));
    }
}
