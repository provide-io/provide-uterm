//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package controlchannel

import "testing"

func TestHasLoneSurrogate(t *testing.T) {
	for text, want := range map[string]bool{
		`{}`:                      false,
		`"\u00e9\n\\ud800"`:       false, // a backslash, and then text
		`"\ud83d\ude00"`:          false,
		`"\uD83D\uDE00"`:          false,
		`"\ud7ff\ue000"`:          false,
		`"\ud800"`:                true,
		`"\udfff"`:                true,
		`"\udbff-\udc00"`:         true,
		`"\ud800\ud800\udc00"`:    true,
		`"\ud83d\ude00\udc00"`:    true,
		`{"\ud800":1}`:            true,
		`{"a":["\ud800"],"b":""}`: true,
	} {
		if got := HasLoneSurrogate(text); got != want {
			t.Errorf("%s: %v", text, got)
		}
	}
}

// A control chunk has its text as it was sent.
func TestAControlChunkHasItsText(t *testing.T) {
	const text = `{"b": "\ud800", "a":1.0}`
	chunks, err := NewDecoder(DecoderOptions{}).Feed("x\x10\x0200000018:" + text + "y")
	if err != nil || len(chunks) != 3 {
		t.Fatal(chunks, err)
	}
	if got := chunks[1].(ControlChunk).Text; got != text {
		t.Errorf("text %q", got)
	}
}
