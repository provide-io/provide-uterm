//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Vnc;

/// <summary>
/// The way of a client's messages to the VNC server, which remembers what went through as
/// pressed and not as let go. Whoever held a key when his lease ended cannot let it go any
/// more, and the next one would type with it. So the relay does it.
/// </summary>
internal sealed class HeldDown(Stream upstream)
{
    /// <summary>RFB client messages (RFC 6143, 7.5).</summary>
    internal const byte KeyEvent = 4;

    /// <summary>As <see cref="KeyEvent"/>, for the pointer and its buttons.</summary>
    internal const byte PointerEvent = 5;

    /// <summary>How long a key may stay down after the lease of whoever held it has ended.</summary>
    private static readonly TimeSpan LetGoWithin = TimeSpan.FromMilliseconds(100);

    private readonly object _lock = new();
    private readonly List<byte[]> _keys = []; // in the order they were pressed
    private byte[]? _pointer;

    /// <summary>
    /// Pass on one message, which comes whole: what is let go must not land inside of it.
    /// </summary>
    public void Pass(ReadOnlySpan<byte> message)
    {
        lock (_lock)
        {
            upstream.Write(message);
            if (message[0] == KeyEvent)
            {
                var key = message[4..].ToArray();
                var at = _keys.FindIndex(one => one.AsSpan().SequenceEqual(key));
                if (message[1] == 0 && at >= 0) _keys.RemoveAt(at);
                if (message[1] != 0 && at < 0) _keys.Add(key);
            }
            else if (message[0] == PointerEvent)
            {
                _pointer = message[1] == 0 ? null : message[2..].ToArray();
            }
        }
    }

    /// <summary>Release it all, the last key first and the buttons where the pointer is.</summary>
    public void LetGo()
    {
        lock (_lock)
        {
            var releases = _keys.AsEnumerable().Reverse().Select(key => (byte[])[KeyEvent, 0, 0, 0, .. key]).ToList();
            if (_pointer is not null) releases.Add([PointerEvent, 0, .. _pointer]);
            _keys.Clear();
            _pointer = null;
            try
            {
                foreach (var release in releases) upstream.Write(release);
            }
            catch (Exception error) when (error is IOException or ObjectDisposedException)
            {
                // A console that is gone has let go of everything.
            }
        }
    }

    /// <summary>Let go as soon as <paramref name="mayInject"/> says no, until the relay ends.</summary>
    public async Task LetGoWithTheLeaseAsync(Func<bool> mayInject, CancellationToken ended)
    {
        using var timer = new PeriodicTimer(LetGoWithin);
        try
        {
            while (true)
            {
                await timer.WaitForNextTickAsync(ended).ConfigureAwait(false);
                if (!mayInject()) LetGo();
            }
        }
        catch (OperationCanceledException)
        {
            // the relay has ended
        }
    }
}
