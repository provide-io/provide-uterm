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

    // json.loads yields an int for "-0" and a float for "1.0", "-0.0" and "1e0";
    // load_palette takes only ints, and Python's bool is one. It returns the bool
    // itself, which prints as "True" in an escape; here it is the 1 it equals.
    [Theory]
    [InlineData("true", 1)]
    [InlineData("false", 0)]
    [InlineData("-0", 0)]
    [InlineData("255", 255)]
    [InlineData("1.0", null)]
    [InlineData("-0.0", null)]
    [InlineData("1e0", null)]
    [InlineData("256", null)]
    [InlineData("-1", null)]
    [InlineData("null", null)]
    [InlineData("\"1\"", null)]
    [InlineData("[1]", null)]
    [InlineData("99999999999999999999999", null)]
    public void LoadPalette_reads_integer_literals(string literal, int? expected)
    {
        var path = Write(Encoding.UTF8.GetBytes($"[ {literal} , 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]"));
        if (expected is null)
        {
            Assert.Throws<FormatException>(() => FileIoHelper.LoadPalette(path));
            return;
        }

        var palette = FileIoHelper.LoadPalette(path);
        Assert.Equal(expected, palette[0]);
        Assert.Equal($"\u001b[38;5;{expected}m", Ansi.Upgrade.UpgradeTo256("\u001b[30m", palette));
    }

    [Fact]
    public void LoadPalette_rejects_a_byte_order_mark()
    {
        var path = Write(Encoding.UTF8.GetBytes("\ufeff[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]"));
        Assert.ThrowsAny<System.Text.Json.JsonException>(() => FileIoHelper.LoadPalette(path));
    }

    // A write-only open of a fifo waits for a reader, so one planted at a
    // recording path would hang the caller instead of being refused.
    [Fact]
    public async Task SecureOpenAppend_refuses_a_fifo_without_waiting_for_a_reader()
    {
        if (OperatingSystem.IsWindows())
        {
            return;
        }

        var fifo = MakeFifo("pipe.jsonl");
        await RefusedPromptly(fifo, () => FileIoHelper.SecureOpenAppend(fifo).Dispose());

        // With a reader the open succeeds, and the fifo is refused all the same.
        using var reader = new FileStream(fifo, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite);
        Assert.Throws<IOException>(() => FileIoHelper.SecureOpenAppend(fifo).Dispose());
    }

    // Starting a session first reads the file at the path to see whose recording
    // it is. A fifo is nobody's: it is moved aside and a regular file recorded.
    [Fact]
    public async Task Recording_start_and_append_do_not_wait_on_a_fifo()
    {
        if (OperatingSystem.IsWindows())
        {
            return;
        }

        var fifo = MakeFifo("s1.jsonl");
        using var store = new Recording.LocalFileStore(_dir);
        await RefusedPromptly(fifo, () => store.AppendEventsAsync("s1", []).GetAwaiter().GetResult());

        var start = Task.Run(() => store.StartSessionAsync("s1", new Dictionary<string, object?> { ["instance"] = "i1" }));
        await Promptly(fifo, start);
        await start;
        await store.EndSessionAsync("s1");
        Assert.Contains("log_start", await File.ReadAllTextAsync(fifo), StringComparison.Ordinal);
    }

    [Fact]
    public void SecureOpenAppend_appends_to_an_existing_file()
    {
        var path = Write("one\n"u8.ToArray());
        for (var i = 0; i < 2; i++)
        {
            using var fs = FileIoHelper.SecureOpenAppend(path);
            fs.Write("two\n"u8);
        }

        Assert.Equal("one\ntwo\ntwo\n", File.ReadAllText(path));
    }

    private string MakeFifo(string name)
    {
        var path = Path.Combine(_dir, name);
        using var mkfifo = System.Diagnostics.Process.Start("mkfifo", [path]);
        mkfifo.WaitForExit();
        Assert.Equal(0, mkfifo.ExitCode);
        return path;
    }

    private static async Task RefusedPromptly(string fifo, Action open)
    {
        var task = Task.Run(open);
        await Promptly(fifo, task);
        await Assert.ThrowsAsync<IOException>(() => task);
    }

    private static async Task Promptly(string fifo, Task task)
    {
        if (await Task.WhenAny(task, Task.Delay(TimeSpan.FromSeconds(10))) != task)
        {
            // Open both ends to release the blocked thread before failing.
            using var release = new FileStream(fifo, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite);
            Assert.Fail("blocked on a fifo with no peer");
        }
    }
}
