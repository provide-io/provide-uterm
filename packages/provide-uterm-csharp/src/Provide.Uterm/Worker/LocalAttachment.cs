//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Text;
using Provide.Uterm.Overlay;

namespace Provide.Uterm.Worker;

/// <summary>Decode local worker output and translate a single key for a pending prompt.</summary>
public sealed class LocalAttachment : IDisposable
{
    private readonly object _gate = new();
    private static readonly UTF8Encoding Strict = new(false, true);
    private byte[] _pending = [];
    private LocalOverlay? _overlay;
    private bool _replied;
    private uint _id;

    /// <summary>Return bytes to display, holding partial control frames for the next read.</summary>
    public byte[] Display(ReadOnlySpan<byte> data)
    {
        lock (_gate)
        {
            if (_pending.Length != 0)
            {
                data = (byte[])[.. _pending, .. data];
                _pending = [];
            }
            using var output = new MemoryStream();
            while (!data.IsEmpty)
            {
                var escape = data.IndexOf((byte)0x1d);
                if (escape < 0)
                {
                    output.Write(data);
                    data = [];
                    break;
                }
                output.Write(data[..escape]);
                data = data[escape..];
                if (data.Length < 2) break;
                if (data[1] == 0x1d)
                {
                    output.WriteByte(0x1d);
                    data = data[2..];
                    continue;
                }
                if (data[1] != 'P' && data[1] != 'E') throw new IOException("invalid local frame");
                if (data.Length < 6) break;
                var id = BinaryPrimitives.ReadUInt32BigEndian(data[2..]);
                if (data[1] == 'E')
                {
                    if (_overlay is null || _id != id) throw new IOException("invalid local prompt end");
                    _overlay.Restore("");
                    _overlay = null;
                    data = data[6..];
                    continue;
                }
                if (data.Length < 10) break;
                var cols = BinaryPrimitives.ReadUInt16BigEndian(data[6..]);
                var length = BinaryPrimitives.ReadUInt16BigEndian(data[8..]);
                if (_overlay is not null || cols is < 2 or > 512 || length is 0 or > 2048)
                    throw new IOException("invalid local prompt");
                if (data.Length < length + 10) break;
                try { _overlay = new LocalOverlay(Strict.GetString(data.Slice(10, length)), cols); }
                catch (ArgumentException ex) { throw new IOException("invalid local prompt", ex); }
                _id = id;
                _replied = false;
                output.Write(Encoding.UTF8.GetBytes(_overlay.Draw()));
                data = data[(length + 10)..];
            }
            _pending = data.ToArray();
            return output.ToArray();
        }
    }

    /// <summary>Consume the entire read during a prompt, including any bytes following the key.
    /// A true return with an empty reply means the caller should wait for more data.</summary>
    public bool TryReply(ReadOnlySpan<byte> keys, out byte[] reply)
    {
        lock (_gate)
        {
            reply = [];
            if (_overlay is null) return false;
            if (_replied) return true;
            var result = _overlay.Feed(keys);
            if (result.Kind == "pending") return true;
            _replied = true;
            var key = Encoding.UTF8.GetBytes(result.Key ?? "");
            reply = [0x1d, (byte)'K', 0, 0, 0, 0, (byte)key.Length, .. key];
            BinaryPrimitives.WriteUInt32BigEndian(reply.AsSpan(2), _id);
            return true;
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            _overlay?.Restore("");
            _overlay = null;
            _pending = [];
        }
    }
}
