//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;
using Provide.Uterm.Frames;

namespace Provide.Uterm.Hub;

/// <summary>
/// What one browser is told once it is greeted. Port of <c>bridge/hub/startup_backlog.py</c>.
///
/// The hello, the state of the hijack, who is there and the last screen come first, and
/// each is as of the browser's registration. So whatever is broadcast after that is in none
/// of them, and is held for the browser until it has them: output in its order, up to the
/// screen that stands for it.
///
/// Two are not held as they are. Of the states of a hijack only that there was one, because
/// its owner is "me" for one browser and "other" for the rest, so it is made when it is
/// delivered. And a <c>presence_update</c> not at all: it says where a cursor is, and the
/// next one says it again.
///
/// What is held has the bound of the browser's outbox, and past it the same happens: output
/// gives way to the last screen, and a browser for which too much is left even so is closed.
/// </summary>
internal sealed class StartupBacklog
{
    internal static readonly Dictionary<string, object?> SomeHijackState = new() { ["type"] = FrameTypeNames.HijackState };

    internal WaitingFrames<Dictionary<string, object?>> Waiting { get; } = new();

    /// <summary>More was said than may wait, and none of it output.</summary>
    internal bool TooMuch { get; private set; }

    /// <summary>Hold a frame, which is so many characters long as it is sent.</summary>
    internal void Hold(Dictionary<string, object?> frame, int chars)
    {
        var type = frame.GetValueOrDefault("type") as string;
        if (type == FrameTypeNames.Snapshot) Waiting.Forget(held => held.Output);
        if (type == FrameTypeNames.HijackState) Waiting.Forget(held => ReferenceEquals(held.Frame, SomeHijackState));
        TooMuch |= !Waiting.Keep(frame, chars, type is FrameTypeNames.Term or FrameTypeNames.Snapshot);
    }

    /// <summary>A frame as a browser is sent it: the terminal's output is no control frame.</summary>
    internal static string Encode(Dictionary<string, object?> frame) =>
        frame.GetValueOrDefault("type") as string == FrameTypeNames.Term
            ? ControlChannelCodec.EncodeTerminalData(frame.GetValueOrDefault("data") as string ?? "")
            : ControlChannelCodec.EncodeControlFrame(frame);
}
