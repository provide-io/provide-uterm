//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


namespace Provide.Uterm.Vt;

public partial class Screen
{
    // Worker views have a separate DEC alternate grid. Preserve the ordinary
    // emulator's reference semantics for consumers of the original VT corpus.
    internal bool WorkerMode { get; set; }
    private Dictionary<int, Dictionary<int, Char>>? _primary;
    private Dictionary<int, Dictionary<int, Char>>? _alternate;
    private Cursor? _primaryCursor;
    private Savepoint[]? _primarySavepoints;

    private void ResetBuffers()
    {
        _primary = _alternate = null;
        _primaryCursor = null;
        _primarySavepoints = null;
        _savepoints.Clear();
    }

    private void SelectBuffer(int[] modes)
    {
        var alternate = HasMode(47 << 5) || HasMode(1047 << 5) || HasMode(1049 << 5);
        if (alternate == (_primary is not null)) return;
        if (alternate)
        {
            _primary = _buffer;
            _primarySavepoints = _savepoints.ToArray();
            _savepoints.Clear();
            if (HasMode(1049 << 5))
            {
                _primaryCursor = _cursor;
                CursorPosition(0, 0);
            }
            _buffer = HasMode(47 << 5) && _alternate is not null ? _alternate : new();
            _alternate = null;
        }
        else
        {
            _alternate = modes.Contains(47) ? _buffer : null;
            _buffer = _primary!;
            _primary = null;
            _savepoints.Clear();
            _savepoints.AddRange(_primarySavepoints!);
            _primarySavepoints = null;
            if (_primaryCursor is { } saved)
            {
                _cursor = saved;
                _cursor.Hidden = !HasMode(ModeCodes.Dectcem);
                _primaryCursor = null;
            }
        }
        EnsureHBounds();
        EnsureVBounds(false);
    }

    private void ClipInactiveBuffer(int lines, int columns)
    {
        if ((_primary ?? _alternate) is not { } inactive) return;
        foreach (var y in inactive.Keys.Where(y => y >= lines).ToArray()) inactive.Remove(y);
        foreach (var line in inactive.Values)
            foreach (var x in line.Keys.Where(x => x >= columns).ToArray()) line.Remove(x);
    }
}
