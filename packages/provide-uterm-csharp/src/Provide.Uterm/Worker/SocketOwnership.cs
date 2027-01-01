//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using Provide.Uterm.Platform;

namespace Provide.Uterm.Worker;

/// <summary>A private hard link keeps the worker's inode reserved until cleanup.</summary>
internal static partial class SocketOwnership
{
    [DllImport("libc", SetLastError = true)]
    private static extern int link([MarshalAs(UnmanagedType.LPUTF8Str)] string source,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string destination);

    [DllImport("libc", SetLastError = true)]
    private static extern int kill(int pid, int sig);

    [GeneratedRegex(@"\A([1-9][0-9]{0,9})-[a-f0-9]{32}\z")]
    private static partial Regex Generation();

    private static string OwnerPath(string path) =>
        FormattableString.Invariant($"{path}.uterm-v1-{Environment.ProcessId}-{Guid.NewGuid():N}");

    internal static string Track(string path)
    {
        var marker = OwnerPath(path);
        if (link(path, marker) != 0) throw new IOException("could not mark worker socket");
        return marker;
    }

    private static bool Same(string path, UnixFiles.Found original)
    {
        var current = UnixFiles.Look(path).Found;
        return current.IsSocket && current.User == UnixFiles.User &&
            current.Device == original.Device && current.Inode == original.Inode;
    }

    internal static void RemoveSame(string path, UnixFiles.Found original)
    {
        if (Same(path, original)) File.Delete(path);
    }

    internal static async Task RecoverAsync(string path, CancellationToken ct)
    {
        var original = UnixFiles.Look(path).Found;
        if (!original.IsSocket || original.User != UnixFiles.User || original.Permissions != 0x180) return;
        var prefix = path + ".uterm-v1-";
        foreach (var marker in Directory.EnumerateFileSystemEntries(Path.GetDirectoryName(path)!))
        {
            if (!marker.StartsWith(prefix, StringComparison.Ordinal)) continue;
            var match = Generation().Match(marker[prefix.Length..]);
            if (!match.Success || !int.TryParse(match.Groups[1].Value, NumberStyles.None,
                CultureInfo.InvariantCulture, out var pid) || !Same(marker, original)) continue;
            if (kill(pid, 0) == 0 || Marshal.GetLastPInvokeError() != 3) continue; // ESRCH only
            using var probe = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(ct);
            deadline.CancelAfter(TimeSpan.FromMilliseconds(150));
            try
            {
                await probe.ConnectAsync(new UnixDomainSocketEndPoint(path), deadline.Token).ConfigureAwait(false);
                return;
            }
            catch (SocketException error) when (error.SocketErrorCode == SocketError.ConnectionRefused) { }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested) { return; }
            ct.ThrowIfCancellationRequested();
            // A single rename of the old generation elects the recovering owner.
            var claim = OwnerPath(path);
            File.Move(marker, claim, overwrite: true);
            if (Same(claim, original))
            {
                RemoveSame(path + ".u", original);
                RemoveSame(path, original);
                RemoveSame(claim, original);
            }
            return;
        }
    }
}
