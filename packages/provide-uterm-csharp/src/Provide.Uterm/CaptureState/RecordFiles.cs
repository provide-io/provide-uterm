//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Platform;

namespace Provide.Uterm.CaptureState;

/// <summary>
/// The files that hold what terminals showed: only this server's user may have written
/// them, and nobody else may read them. Port of the file half of <c>capture_record</c>.
/// </summary>
internal static class RecordFiles
{
    /// <summary>The largest file, read or written.</summary>
    public const int MaxBytes = 16 * 1024 * 1024;

    /// <summary>The name of a file that is being written begins so; one that a crash left is removed.</summary>
    public const string BeingWritten = ".tmp-";

    /// <summary>What is said of a directory that is not there.</summary>
    public const string Missing = "cannot stat: ENOENT";

    private const int OwnerOnly = 0x1C0;

    /// <summary>The bytes of a file that is this user's own.</summary>
    /// <exception cref="RecordException">It is another's, no file, too large, or cannot be read.</exception>
    public static byte[] Read(string path)
    {
        // A link is not followed, and a pipe in the place of a file is not waited for.
        var (handle, error) = UnixFiles.OpenToRead(path);
        using (handle)
        {
            if (error != 0) throw new RecordException($"cannot open: {UnixFiles.ErrorName(error)}");
            var (found, unseen) = UnixFiles.Look(handle);
            if (unseen != 0) throw new RecordException($"cannot stat: {UnixFiles.ErrorName(unseen)}");
            if (!found.IsRegular) throw new RecordException("not a regular file");
            if (found.User != UnixFiles.User) throw new RecordException("owned by another user");
            if (found.Size > MaxBytes) throw new RecordException("too large");
            var content = new byte[found.Size];
            return content[..RandomAccess.Read(handle, content, 0)];
        }
    }

    /// <summary>Put <paramref name="content"/> in the place of the file: after a crash there is the old one or the new one.</summary>
    public static void Write(string path, byte[] content)
    {
        var directory = Path.GetDirectoryName(path)!;
        var written = Path.Combine(directory, BeingWritten + Guid.NewGuid().ToString("N"));
        try
        {
            FileIo.FileIo.WritePrivate(written, content, toDisk: true);
            File.Move(written, path, overwrite: true);
        }
        catch
        {
            File.Delete(written);
            throw;
        }

        UnixFiles.SyncDirectory(directory);
    }

    /// <summary>Why this is not a directory of this user that nobody else may use, or null when it is.</summary>
    public static string? Problem(string directory)
    {
        var (found, error) = UnixFiles.Look(directory);
        if (error != 0) return $"cannot stat: {UnixFiles.ErrorName(error)}";
        if (!found.IsDirectory || found.User != UnixFiles.User) return "not a directory this user owns";
        return found.Permissions == OwnerOnly ? null : $"mode {Convert.ToString(found.Permissions, 8).PadLeft(4, '0')}, not 0700";
    }

    /// <summary>Make the directory for this user alone. The one above it has to be there, for who may use that is not for us to say.</summary>
    /// <exception cref="RecordException">There is one that will not do, or it cannot be made.</exception>
    public static void MakeDirectory(string directory)
    {
        var error = UnixFiles.MakeDirectory(directory);
        if (error is not (0 or UnixFiles.Exists)) throw new RecordException($"{directory}: cannot create: {UnixFiles.ErrorName(error)}");
        if (Problem(directory) is { } problem) throw new RecordException($"{directory}: {problem}");
    }
}
