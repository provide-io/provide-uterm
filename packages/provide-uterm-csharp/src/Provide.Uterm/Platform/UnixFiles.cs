//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;

namespace Provide.Uterm.Platform;

/// <summary>
/// What .NET does not say or do about files on Unix: whose a file is, and opening one
/// without following a link and without waiting. Not for Windows.
/// </summary>
internal static class UnixFiles
{
    internal readonly record struct Found(int Mode, uint User, long Size, ulong Inode, ulong Device = 0)
    {
        private const int TypeMask = 0xF000;

        public bool IsSocket => (Mode & TypeMask) == 0xC000;

        public bool IsRegular => (Mode & TypeMask) == 0x8000;

        public bool IsDirectory => (Mode & TypeMask) == 0x4000;

        public int Permissions => Mode & 0xFFF;
    }

    private const int ReadOnly = 0;
    private static readonly bool Mac = OperatingSystem.IsMacOS();
    private static readonly bool Arm = RuntimeInformation.ProcessArchitecture is Architecture.Arm64 or Architecture.Arm;
    private static readonly int NoFollow = Mac ? 0x100 : Arm ? 0x8000 : 0x20000;
    private static readonly int NonBlocking = Mac ? 0x4 : 0x800;
    private static readonly int CloseOnExec = Mac ? 0x1000000 : 0x80000;

    /// <summary>The user this process acts as.</summary>
    public static uint User => geteuid();

    /// <summary>What is at <paramref name="path"/> itself, a link not followed; or the number of the error.</summary>
    public static (Found Found, int Error) Look(string path) => Ask(buffer => Mac
        ? RuntimeInformation.ProcessArchitecture == Architecture.X64 ? lstat_x64(path, buffer) : lstat(path, buffer)
        : statx(CurrentDirectory, path, NoLink, Basic, buffer));

    /// <summary>What is open as <paramref name="file"/>.</summary>
    public static (Found Found, int Error) Look(SafeHandle file) => Ask(buffer => Mac
        ? RuntimeInformation.ProcessArchitecture == Architecture.X64 ? fstat_x64(file, buffer) : fstat(file, buffer)
        : statx(file, "", EmptyPath, Basic, buffer));

    /// <summary>Open for reading what is at <paramref name="path"/> itself; or the number of the error.</summary>
    public static (Microsoft.Win32.SafeHandles.SafeFileHandle File, int Error) OpenToRead(string path)
    {
        var file = open(path, ReadOnly | NoFollow | NonBlocking | CloseOnExec);
        return (file, file.IsInvalid ? Marshal.GetLastPInvokeError() : 0);
    }

    /// <summary>Make a directory for its owner alone; the number of the error, or 0.</summary>
    public static int MakeDirectory(string path) => mkdir(path, 0x1C0) == 0 ? 0 : Marshal.GetLastPInvokeError();

    /// <summary>Make a rename in <paramref name="directory"/> outlive a crash; a file system that cannot is left as it is.</summary>
    public static void SyncDirectory(string directory)
    {
        var (file, _) = OpenToRead(directory);
        using (file)
        {
            if (!file.IsInvalid) _ = fsync(file);
        }
    }

    public const int NotFound = 2;
    public const int Exists = 17;

    /// <summary>An error by its name, as every port writes it, or by its number.</summary>
    public static string ErrorName(int error) => error switch
    {
        1 => "EPERM",
        NotFound => "ENOENT",
        5 => "EIO",
        13 => "EACCES",
        Exists => "EEXIST",
        20 => "ENOTDIR",
        21 => "EISDIR",
        24 => "EMFILE",
        28 => "ENOSPC",
        30 => "EROFS",
        _ when error == (Mac ? 62 : 40) => "ELOOP",
        _ when error == (Mac ? 63 : 36) => "ENAMETOOLONG",
        _ => error.ToString(System.Globalization.CultureInfo.InvariantCulture),
    };

    private static (Found, int) Ask(Func<byte[], int> ask)
    {
        var said = new byte[512];
        if (ask(said) != 0) return (default, Marshal.GetLastPInvokeError());
        // struct stat of macOS, and struct statx, which is the same for every Linux.
        return (Mac
            ? new Found(BitConverter.ToUInt16(said, 4), BitConverter.ToUInt32(said, 16), BitConverter.ToInt64(said, 96), BitConverter.ToUInt64(said, 8), BitConverter.ToUInt32(said, 0))
            : new Found(BitConverter.ToUInt16(said, 28), BitConverter.ToUInt32(said, 20), BitConverter.ToInt64(said, 40), BitConverter.ToUInt64(said, 32), BitConverter.ToUInt64(said, 136)), 0);
    }

    private const int CurrentDirectory = -100;
    private const int NoLink = 0x100;
    private const int EmptyPath = 0x1000;
    private const uint Basic = 0x7FF;

    [DllImport("libc")]
    private static extern uint geteuid();

    [DllImport("libc", SetLastError = true)]
    private static extern Microsoft.Win32.SafeHandles.SafeFileHandle open([MarshalAs(UnmanagedType.LPUTF8Str)] string path, int flags);

    [DllImport("libc", SetLastError = true)]
    private static extern int mkdir([MarshalAs(UnmanagedType.LPUTF8Str)] string path, uint mode);

    [DllImport("libc", SetLastError = true)]
    private static extern int fsync(SafeHandle file);

    [DllImport("libc", SetLastError = true)]
    private static extern int lstat([MarshalAs(UnmanagedType.LPUTF8Str)] string path, byte[] said);

    [DllImport("libc", SetLastError = true, EntryPoint = "lstat$INODE64")]
    private static extern int lstat_x64([MarshalAs(UnmanagedType.LPUTF8Str)] string path, byte[] said);

    [DllImport("libc", SetLastError = true)]
    private static extern int fstat(SafeHandle file, byte[] said);

    [DllImport("libc", SetLastError = true, EntryPoint = "fstat$INODE64")]
    private static extern int fstat_x64(SafeHandle file, byte[] said);

    [DllImport("libc", SetLastError = true)]
    private static extern int statx(int directory, [MarshalAs(UnmanagedType.LPUTF8Str)] string path, int flags, uint mask, byte[] said);

    [DllImport("libc", SetLastError = true)]
    private static extern int statx(SafeHandle directory, [MarshalAs(UnmanagedType.LPUTF8Str)] string path, int flags, uint mask, byte[] said);
}
