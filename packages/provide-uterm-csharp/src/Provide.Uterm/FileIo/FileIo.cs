//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Ansi;
using Provide.Uterm.Platform;

namespace Provide.Uterm.FileIo;

/// <summary>
/// File I/O helpers for secure recording sinks, BBS screen files, and color palettes.
/// Port of provide.uterm.file_io / packages/provide-uterm-go/fileio.
/// </summary>
public static class FileIo
{
    /// <summary>
    /// Apply POSIX permissions to <paramref name="path"/> where the platform has
    /// them, and do nothing where it does not.
    ///
    /// <c>File.SetUnixFileMode</c> is annotated unsupported on Windows, so every
    /// unguarded call site is a CA1416. The guard is an explicit OS test rather
    /// than a caught <see cref="PlatformNotSupportedException"/> because the
    /// analyzer cannot see through the catch, and because catching hides the
    /// difference between "this platform has no POSIX modes" and "the mode could
    /// not be applied" — only the first is benign.
    /// </summary>
    public static void TrySetUnixFileMode(string path, UnixFileMode mode)
    {
        if (!OsPlatform.HasUnixFileModes)
        {
            return;
        }

        ApplyUnixFileMode(path, mode);
    }

    /// <summary>
    /// Test seam for the chmod itself, so a refused chmod (EPERM on a file
    /// another user owns) can be provoked even when the suite runs as root.
    /// Defaults to <see cref="File.SetUnixFileMode(string, UnixFileMode)"/>;
    /// its only caller is guarded by <see cref="OsPlatform.HasUnixFileModes"/>.
    /// </summary>
#pragma warning disable CA1416 // reached only behind OsPlatform.HasUnixFileModes
    internal static Action<string, UnixFileMode> ApplyUnixFileMode { get; set; } =
        static (path, mode) => File.SetUnixFileMode(path, mode);
#pragma warning restore CA1416

    private static void EnsureOwnerOnlyDir(string directory, UnixFileMode mode)
    {
        Directory.CreateDirectory(directory);
        TrySetUnixFileMode(directory, mode);
    }

    private const UnixFileMode OwnerOnly = UnixFileMode.UserRead | UnixFileMode.UserWrite;

    private static readonly Provide.Telemetry.Logger Log = Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.file_io");

    /// <summary>
    /// Make <paramref name="content"/> the content of the file, which nobody but its owner
    /// may read. Others are kept out before the first byte is written, of a file that was
    /// there already as well; one that cannot be closed to them is not written.
    /// </summary>
    internal static void WritePrivate(string path, ReadOnlySpan<byte> content, bool toDisk = false)
    {
        var options = new FileStreamOptions { Mode = FileMode.OpenOrCreate, Access = FileAccess.Write };
        if (!OperatingSystem.IsWindows()) options.UnixCreateMode = OwnerOnly;
        using var file = new FileStream(path, options);
        TrySetUnixFileMode(path, OwnerOnly);
        file.SetLength(0);
        file.Write(content);
        file.Flush(toDisk);
    }

    /// <summary>
    /// Take the file at <paramref name="path"/>, if there is one, from everybody but its
    /// owner. One of another user stays as it is, and the log says so.
    /// </summary>
    internal static void KeepToOwner(string path)
    {
        if (!OsPlatform.HasUnixFileModes || !File.Exists(path) || (File.GetUnixFileMode(path) & ~(OwnerOnly | UnixFileMode.UserExecute)) == 0) return;
        try
        {
            TrySetUnixFileMode(path, OwnerOnly);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            Log.Warn("others_may_use_private_file", new Dictionary<string, object?> { ["path"] = path, ["error"] = ex.Message });
        }
    }

    /// <summary>
    /// Create/open path for append with owner-only permissions when the platform supports it.
    /// </summary>
    public static FileStream SecureOpenAppend(string path) =>
        SecureOpenAppendMode(path, OwnerOnly,
            UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);

    public static FileStream SecureOpenAppendMode(string path, UnixFileMode mode, UnixFileMode dirMode)
    {
        var dir = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(dir))
        {
            EnsureOwnerOnlyDir(dir, dirMode);
        }

        // Refuse to open through a symlink at the target path when possible.
        if (File.Exists(path))
        {
            // A symlink has a LinkTarget everywhere; the attribute also catches
            // Windows reparse points that are not links (junction-like targets).
            var info = new FileInfo(path);
            if (info.LinkTarget is not null || (info.Attributes & FileAttributes.ReparsePoint) != 0)
            {
                throw new IOException($"refusing to open symlink or reparse-point recording sink: {path}");
            }
        }

        var fs = OpenSeekable(path, FileMode.OpenOrCreate, FileShare.Read);
        fs.Seek(0, SeekOrigin.End);
        TrySetUnixFileMode(path, mode);
        return fs;
    }

    /// <summary>
    /// Open <paramref name="path"/> for reading and writing, refusing a fifo. A
    /// one-way open of a fifo waits for its other end, so a fifo planted at a
    /// recording path would hang the caller; opening both ends never waits.
    /// </summary>
    internal static FileStream OpenSeekable(string path, FileMode mode, FileShare share)
    {
        var fs = new FileStream(path, mode, FileAccess.ReadWrite, share);
        if (fs.CanSeek)
        {
            return fs;
        }

        fs.Dispose();
        throw new IOException($"refusing to open non-regular recording sink: {path}");
    }

    /// <summary>Load a .ans file as latin-1 text.</summary>
    public static string LoadAns(string path)
    {
        var raw = File.ReadAllBytes(path);
        var chars = new char[raw.Length];
        for (var i = 0; i < raw.Length; i++)
        {
            chars[i] = (char)raw[i];
        }

        return new string(chars);
    }

    // Python's utf-8 codec: a bad byte raises, and a BOM is a character.
    private static readonly UTF8Encoding StrictUtf8 = new(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);

    /// <summary>
    /// Load a plain UTF-8 text file with universal newlines (CRLF and CR become
    /// LF), as Python's Path.read_text does. Invalid UTF-8 throws
    /// <see cref="DecoderFallbackException"/>.
    /// </summary>
    public static string LoadTxt(string path) =>
        StrictUtf8.GetString(File.ReadAllBytes(path)).Replace("\r\n", "\n").Replace('\r', '\n');

    // Booleans count as 1 and 0, because Python's bool is an int. TryGetInt32
    // refuses a number spelled as a float (1.0, 1e0), as Python does.
    private static bool TryPaletteEntry(JsonElement el, out int value)
    {
        value = el.ValueKind == JsonValueKind.True ? 1 : 0;
        return el.ValueKind is JsonValueKind.True or JsonValueKind.False
            || (el.ValueKind == JsonValueKind.Number && el.TryGetInt32(out value) && value is >= 0 and <= 255);
    }

    /// <summary>Load a JSON 256-color palette (list of 16 ints 0-255).</summary>
    public static int[] LoadPalette(string path)
    {
        if (string.IsNullOrEmpty(path))
        {
            return (int[])AnsiConstants.DefaultPalette.Clone();
        }

        var raw = StrictUtf8.GetString(File.ReadAllBytes(path));
        using var doc = JsonDocument.Parse(raw);
        if (doc.RootElement.ValueKind != JsonValueKind.Array || doc.RootElement.GetArrayLength() != 16)
        {
            throw new FormatException("palette map must be a JSON list of 16 integers");
        }

        var outArr = new int[16];
        var i = 0;
        foreach (var el in doc.RootElement.EnumerateArray())
        {
            if (!TryPaletteEntry(el, out var v))
            {
                throw new FormatException("palette map values must be integers in 0..255");
            }

            outArr[i++] = v;
        }

        return outArr;
    }
}
