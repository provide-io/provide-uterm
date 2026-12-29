//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;

namespace Provide.Uterm.Tunnel;

/// <summary>
/// The text of a tunnel's channels, whose bytes are cut into frames anywhere. The bytes of
/// a character that is not whole yet wait for the next frame of their channel. What is no
/// UTF-8 becomes a replacement character.
/// </summary>
internal sealed class TunnelText
{
    private readonly SortedDictionary<int, Decoder> _decoders = [];

    internal string More(int channel, byte[] payload)
    {
        if (!_decoders.TryGetValue(channel, out var decoder)) _decoders[channel] = decoder = Encoding.UTF8.GetDecoder();
        return Decode(decoder, payload, flush: false);
    }

    /// <summary>What is left of a channel, which begins anew if it goes on.</summary>
    internal string End(int channel) =>
        _decoders.Remove(channel, out var decoder) ? Decode(decoder, [], flush: true) : "";

    internal string EndAll() => string.Concat(_decoders.Keys.ToList().Select(End));

    private static string Decode(Decoder decoder, byte[] payload, bool flush)
    {
        var text = new char[decoder.GetCharCount(payload, flush)];
        decoder.GetChars(payload, text, flush);
        return new string(text);
    }
}
