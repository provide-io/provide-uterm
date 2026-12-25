//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vt

import (
	"strings"
	"testing"
)

// Terminal output is untrusted, so nothing it sends may grow state without
// bound. conformance replays the shared corpus of hostile streams.

func TestSavedCursorsAreCapped(t *testing.T) {
	scr := NewScreen(80, 24)
	st := NewStream(scr)
	st.Feed("\x1b[1;1H\x1b7")                                       // oldest, dropped
	st.Feed("\x1b[1;2H" + strings.Repeat("\x1b7", maxSavepoints-1)) // kept
	st.Feed("\x1b[1;3H\x1b7")                                       // newest
	if got := len(scr.savepoints); got != maxSavepoints {
		t.Fatalf("saved cursors = %d, want %d", got, maxSavepoints)
	}
	if x := scr.savepoints[0].cursor.X; x != 1 {
		t.Errorf("oldest kept savepoint is at column %d, want 1", x)
	}
	st.Feed("\x1b8")
	if scr.cursor.X != 2 {
		t.Errorf("restore gave column %d, want the newest save, 2", scr.cursor.X)
	}
}

func TestOSCTextIsCapped(t *testing.T) {
	scr := NewScreen(80, 24)
	st := NewStream(scr)
	st.Feed("\x1b]2;")
	for range 3 {
		st.Feed(strings.Repeat("a", maxOSCBytes/2) + "\x1bx")
	}
	if got := st.oscParam.Len(); got != maxOSCBytes {
		t.Fatalf("buffered OSC text = %d bytes, want %d", got, maxOSCBytes)
	}
	// The sequence still ends at its terminator, and later text is drawn.
	st.Feed("\x07ok")
	if got := scr.rowText(0); !strings.HasPrefix(got, "ok") {
		t.Errorf("row after the sequence = %q", got)
	}
	if got := len(scr.Title()); got != maxOSCBytes-1 { // less the leading ";"
		t.Errorf("title = %d bytes, want %d", got, maxOSCBytes-1)
	}
}

// An escape that does not end the string is collected with the character after
// it, or not at all: half of the pair would be text the output never held.
func TestOSCEscapePairIsCappedWhole(t *testing.T) {
	scr := NewScreen(80, 24)
	st := NewStream(scr)
	kept := strings.Repeat("a", maxOSCBytes-2) // one byte of room after the ";"
	st.Feed("\x1b]2;" + kept + "\x1bx\x07")
	if got := scr.Title(); got != kept {
		t.Errorf("title = %d bytes ending %q, want %d", len(got), got[len(got)-1:], len(kept))
	}
}

func TestCSIParametersAreCapped(t *testing.T) {
	scr := NewScreen(80, 24)
	st := NewStream(scr)
	st.Feed("\x1b[" + strings.Repeat("1;", 2*maxCSIParams))
	if got := len(st.csiParams); got != maxCSIParams {
		t.Fatalf("CSI parameters = %d, want %d", got, maxCSIParams)
	}
	st.Feed("1mok")
	if c := scr.buffer[0][0]; c.Data != "o" || !c.Bold {
		t.Errorf("cell after the sequence = %+v, want a bold o", c)
	}
}

func TestCombiningMarksPerCellAreCapped(t *testing.T) {
	const mark = "\u0315" // two bytes, never composes
	scr := NewScreen(3, 2)
	st := NewStream(scr)
	st.Feed("a" + strings.Repeat(mark, maxCombiningBytes))
	want := "a" + strings.Repeat(mark, maxCombiningBytes/len(mark))
	if got := scr.buffer[0][0].Data; got != want {
		t.Errorf("cell holds %d bytes, want %d", len(got), len(want))
	}
	// The same holds for the previous line's last cell, reached from column 0.
	st.Feed("\x1b[1;3Hz\x1b[2;1H" + strings.Repeat(mark, maxCombiningBytes))
	if got := len(scr.buffer[0][2].Data); got != len(want) {
		t.Errorf("wrapped cell holds %d bytes, want %d", got, len(want))
	}
}

// FuzzStreamStateIsBounded feeds arbitrary output, repeated so that anything
// that accumulates does, and checks every cap and that nothing panics.
func FuzzStreamStateIsBounded(f *testing.F) {
	for _, seed := range []string{"\x1b7", "\x1b]0;a", "\x1b[1;", "a\u0301\u0315", "\x1b[?1049h\x1b#8", "\x9b\x9d\x1b\\"} {
		f.Add(seed)
	}
	f.Fuzz(func(t *testing.T, chunk string) {
		if len(chunk) > 64 {
			t.Skip("long chunks add time, not states")
		}
		scr := NewScreen(20, 5)
		st := NewStream(scr)
		for range 1100 {
			st.Feed(chunk)
		}
		if n := len(scr.savepoints); n > maxSavepoints {
			t.Errorf("saved cursors = %d", n)
		}
		if n := st.oscParam.Len(); n > maxOSCBytes {
			t.Errorf("OSC text = %d bytes", n)
		}
		if n := len(st.csiParams); n > maxCSIParams {
			t.Errorf("CSI parameters = %d", n)
		}
		for _, line := range scr.buffer {
			for _, cell := range line {
				if n := len(cell.Data); n > maxCombiningBytes+8 {
					t.Errorf("cell = %d bytes", n)
				}
			}
		}
	})
}
