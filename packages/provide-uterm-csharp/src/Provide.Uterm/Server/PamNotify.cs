//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Runtime.InteropServices;
using Provide.Uterm.Pty;

namespace Provide.Uterm.Server;

/// <summary>Line-delimited PAM events. A peer gets five seconds per line and never an unbounded buffer.</summary>
internal sealed class PamNotify(List<long>? uids, Func<PamEvent, Task> receive, Action<string> warn)
{
    private readonly SemaphoreSlim _events = new(1, 1);

    internal static bool Allowed(Socket peer, List<long>? allowed)
    {
        if (allowed is null) return true;
        if (OperatingSystem.IsMacOS()) return getpeereid(peer.SafeHandle, out var user, out _) == 0 && allowed.Contains(user);
        return CaptureSocket.Peer(peer) is { } identity && allowed.Contains(identity.User);
    }

    [DllImport("libc")]
    private static extern int getpeereid(SafeSocketHandle socket, out uint uid, out uint gid);

    internal async Task ListenAsync(Socket listener, CancellationToken ct)
    {
        List<Task> peers = [];
        using (listener)
        {
            try
            {
                while (!ct.IsCancellationRequested)
                {
                    if (peers.Count == 16) await Task.WhenAny(peers).ConfigureAwait(false);
                    peers.RemoveAll(t => t.IsCompleted);
                    var peer = await listener.AcceptAsync(ct).ConfigureAwait(false);
                    peers.Add(HandleAsync(peer, ct));
                }
            }
            catch (OperationCanceledException) when (ct.IsCancellationRequested) { }
            catch (SocketException) { warn("pam_notify_listener_failed"); }
            finally { await Task.WhenAll(peers).ConfigureAwait(false); }
        }
    }

    private async Task HandleAsync(Socket peer, CancellationToken ct)
    {
        using var socket = peer;
        if (!Allowed(peer, uids))
        {
            warn("pam_notify_peer_refused");
            return;
        }

        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var buffer = new byte[4096];
        var line = new byte[PamEvent.MaxBytes];
        var count = 0;
        try
        {
            timeout.CancelAfter(TimeSpan.FromSeconds(5));
            while (!ct.IsCancellationRequested)
            {
                var n = await socket.ReceiveAsync(buffer, SocketFlags.None, timeout.Token).ConfigureAwait(false);
                for (var i = 0; i < n; i++)
                {
                    if (count < line.Length) line[count++] = buffer[i];
                    else count = line.Length + 1;
                    if (buffer[i] != '\n') continue;
                    timeout.CancelAfter(Timeout.Infinite);
                    await DeliverAsync(line, count, ct).ConfigureAwait(false);
                    count = 0;
                    timeout.CancelAfter(TimeSpan.FromSeconds(5));
                }
                if (n != 0) continue;
                if (count > 0) await DeliverAsync(line, count, ct).ConfigureAwait(false);
                break;
            }
        }
        catch (Exception error) when (error is OperationCanceledException or IOException or SocketException) { }
    }

    private async Task DeliverAsync(byte[] line, int length, CancellationToken ct)
    {
        if (length > line.Length || PamEvent.Parse(line.AsSpan(0, length)) is not { } login) return;
        await _events.WaitAsync(ct).ConfigureAwait(false);
        try { await receive(login).ConfigureAwait(false); }
        catch (Exception) { warn("pam_notify_handler_failed"); }
        finally { _events.Release(); }
    }
}
