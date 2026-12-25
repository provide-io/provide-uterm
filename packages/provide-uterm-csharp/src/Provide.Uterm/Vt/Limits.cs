//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Vt;

/// <summary>
/// Caps on state that terminal output can grow, the same as Python's
/// provide.uterm._vt_limits. Real programs stay far below all four, so output
/// within them renders identically.
/// </summary>
internal static class Limits
{
    /// <summary>Most cursors DECSC keeps; the oldest is dropped.</summary>
    internal const int MaxSavepoints = 1024;

    /// <summary>
    /// Most OSC text collected, in UTF-8 bytes; the rest is discarded up to the
    /// terminator.
    /// </summary>
    internal const int MaxOscBytes = 64 * 1024;

    /// <summary>Most parameters one control sequence keeps.</summary>
    internal const int MaxCsiParams = 4096;

    /// <summary>
    /// Most combining-mark text on one cell, in UTF-8 bytes. Each mark
    /// renormalizes the cell, so an uncapped pile is also quadratic.
    /// </summary>
    internal const int MaxCombiningBytes = 256;
}
