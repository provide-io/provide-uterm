//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;

namespace Provide.Uterm.Vnc;

/// <summary>
/// RFB client→server input filter (Go <c>filterRFBInput</c> / Python
/// <c>filter_rfb_client_input</c> parity). Used for human VNC relay: pass-through
/// handshake and non-input messages; gate Key/Pointer/CutText on <see cref="CanInject"/>.
/// Null policy fails closed (drops inject messages).
/// </summary>
public static class RfbInputFilter
{
    public const int MaxCutText = 1 << 20;

    public delegate bool CanInject(string sessionId, string leaseId, string principalId, string principalRole);

    public static Task FilterClientInputAsync(
        Stream dst,
        Stream src,
        CanInject? canInject,
        string sessionId,
        string leaseId,
        string principalId,
        string principalRole,
        CancellationToken cancellationToken = default) =>
        FilterClientInputAsync(
            dst, src, () => canInject is not null && canInject(sessionId, leaseId, principalId, principalRole), new HeldDown(dst), cancellationToken);

    /// <summary>
    /// As above, by way of <paramref name="held"/>. <paramref name="mayInject"/> is asked for
    /// each key, click and paste.
    /// </summary>
    internal static async Task FilterClientInputAsync(
        Stream dst, Stream src, Func<bool> mayInject, HeldDown held, CancellationToken cancellationToken)
    {
        // ProtocolVersion
        await CopyExactAsync(dst, src, 12, cancellationToken).ConfigureAwait(false);
        // Security type None only
        var sec = await ReadExactAsync(src, 1, cancellationToken).ConfigureAwait(false);
        if (sec[0] != 1)
        {
            throw new InvalidOperationException($"unsupported security type {sec[0]}");
        }

        dst.Write(sec);
        await CopyExactAsync(dst, src, 1, cancellationToken).ConfigureAwait(false);

        while (true)
        {
            byte[] type;
            try
            {
                type = await ReadExactAsync(src, 1, cancellationToken).ConfigureAwait(false);
            }
            catch (EndOfStreamException)
            {
                return;
            }

            var length = type[0] switch
            {
                0 => 19, // SetPixelFormat
                2 => 3, // SetEncodings, before the encodings
                3 => 9, // FramebufferUpdateRequest
                HeldDown.KeyEvent => 7,
                HeldDown.PointerEvent => 5,
                6 => 7, // ClientCutText, before the text
                _ => throw new InvalidOperationException($"unknown RFB client message type: {type[0]}"),
            };
            var head = await ReadExactAsync(src, length, cancellationToken).ConfigureAwait(false);
            var rest = type[0] switch
            {
                2 => BinaryPrimitives.ReadUInt16BigEndian(head.AsSpan(1, 2)) * 4u,
                // The high bit marks an extended clipboard message, outside the payload length.
                6 => BinaryPrimitives.ReadUInt32BigEndian(head.AsSpan(3, 4)) & 0x7fff_ffffu,
                _ => 0u,
            };
            if (type[0] == 6 && rest > MaxCutText)
            {
                throw new InvalidOperationException("ClientCutText too large");
            }

            var body = await ReadExactAsync(src, (int)rest, cancellationToken).ConfigureAwait(false);
            if (type[0] < HeldDown.KeyEvent || mayInject())
            {
                held.Pass([.. type, .. head, .. body]);
            }
        }
    }

    private static async Task<byte[]> ReadExactAsync(Stream src, int n, CancellationToken ct)
    {
        var buf = new byte[n];
        var off = 0;
        while (off < n)
        {
            ct.ThrowIfCancellationRequested();
            var read = await src.ReadAsync(buf.AsMemory(off, n - off), ct).ConfigureAwait(false);
            if (read <= 0)
            {
                throw new EndOfStreamException($"short read: want {n}, got {off}");
            }

            off += read;
        }

        return buf;
    }

    private static async Task CopyExactAsync(Stream dst, Stream src, int n, CancellationToken ct)
    {
        var buf = await ReadExactAsync(src, n, ct).ConfigureAwait(false);
        dst.Write(buf);
    }
}
