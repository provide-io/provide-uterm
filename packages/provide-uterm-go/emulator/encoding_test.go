//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package emulator

import (
	"strings"
	"testing"
)

func TestEncodings(t *testing.T) {
	for encoding, want := range map[Encoding]struct{ text, back string }{
		CP437:  {"é═", "\x82\xcd"},
		Latin1: {"\u0082Í", "\x82\xcd"},
		UTF8:   {"\ufffd\ufffd", "\ufffd\ufffd"},
	} {
		got := encoding.Decode([]byte("\x82\xcd"))
		if got != want.text || string(encoding.Encode(got)) != want.back {
			t.Errorf("%d: %q and back %q", encoding, got, encoding.Encode(got))
		}
	}
	for encoding, want := range map[Encoding]string{CP437: "├⌐", Latin1: "Ã©", UTF8: "é"} {
		e := NewWithEncoding(8, 1, "", encoding)
		e.Process([]byte("\xc3"))
		e.Process([]byte("\xa9"))
		if got := e.GetSnapshot().Screen; strings.TrimRight(got, " ") != want {
			t.Errorf("%d: shows %q, want %q", encoding, got, want)
		}
	}
}
