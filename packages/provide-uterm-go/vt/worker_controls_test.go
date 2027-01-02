//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vt

import (
	"strings"
	"testing"
)

func TestDiscardedStrings(t *testing.T) {
	for _, input := range []string{"\x1b_abc\x1b\\", "\x1bPabc\x18", "\x1b^abc\x1a", "\x1bX" + strings.Repeat("x", 1<<17) + "\x1b[0m", "\u0090foo\u009c", "\u0098foo\u009c", "\u009efoo\u009c", "\u009ffoo\u009c", "\x1b[<u", "\x1b[>4;2m", "\x1b[=1u", "\x1b[?7C", "\x1b[8!!D", "\x1b[12:1m", "\x1b[>11\x1b[0m", "\x1b[<\x18", "\x1b[1\x1b[0m"} {
		s := NewScreen(20, 3)
		st := NewStream(s)
		st.StrictControls = true
		st.Feed("A")
		for _, r := range input {
			st.Feed(string(r))
		}
		st.Feed("B")
		if s.At(0, 1).Data != "B" || s.Cursor().X != 2 || s.Cursor().Attrs != defaultCharPlain {
			t.Errorf("control %.20q changed screen", input)
		}
	}
}

func TestWorkerPrimaryBufferResize(t *testing.T) {
	s := NewScreen(20, 3)
	s.WorkerMode = true
	s.Draw("shell")
	s.SetMode(true, 1049)
	s.SelectGraphicRendition(38, 5, 131)
	s.Draw("app")
	if s.At(0, 0).FG != "index:131" {
		t.Fatal("lost palette index")
	}
	s.Resize(3, 4)
	s.ResetMode(true, 1049)
	if s.At(0, 0).Data != "s" || s.Cursor().X > 4 || s.HasMode(1049<<5) {
		t.Fatal("primary not restored after resize")
	}
}

func TestWorkerUnderlineColorConsumption(t *testing.T) {
	s := NewScreen(5, 1)
	s.WorkerMode = true
	for _, attrs := range [][]int{{58, 5, 8}, {58, 2, 8, 5, 9}, {58, 9}, {58}, {58, 2, 1}} {
		s.SelectGraphicRendition(attrs...)
		if s.Cursor().Attrs != defaultCharPlain {
			t.Fatalf("unexpected style after %v", attrs)
		}
	}
}
