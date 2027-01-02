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
		if e.Finish() {
			t.Errorf("%d: finishing a complete character added output", encoding)
		}
		if got := e.GetSnapshot().Screen; strings.TrimRight(got, " ") != want {
			t.Errorf("%d: shows %q, want %q", encoding, got, want)
		}
	}
}

func TestDecoderKeepsPartialCharactersPerStream(t *testing.T) {
	left, right := UTF8.Decoder(), UTF8.Decoder()
	if got := left([]byte("a\xc3")); got != "a" {
		t.Fatalf("first stream emitted %q before the character was complete", got)
	}
	if got := right([]byte("b\xe2\x82")); got != "b" {
		t.Fatalf("second stream emitted %q before the character was complete", got)
	}
	if got := left([]byte{0xa9}); got != "é" {
		t.Errorf("first stream completed with %q", got)
	}
	if got := right([]byte{0xac}); got != "€" {
		t.Errorf("second stream completed with %q", got)
	}

	// The same leading byte is already a complete character in either single-byte codec.
	for encoding, want := range map[Encoding]string{CP437: "├", Latin1: "Ã"} {
		if got := encoding.Decoder()([]byte{0xc3}); got != want {
			t.Errorf("%d: first read returned %q, want %q", encoding, got, want)
		}
	}
}

func TestFinishDisplaysTruncatedUTF8Once(t *testing.T) {
	e := NewWithEncoding(4, 1, "", UTF8)
	e.Process([]byte("A\xe2\x82"))
	before := e.GetSnapshot()
	if before.Screen != "A   " || before.RawTail != "A" || before.Cursor.X != 1 {
		t.Fatalf("before end of stream: screen %q, tail %q, cursor %+v", before.Screen, before.RawTail, before.Cursor)
	}
	if !e.Finish() {
		t.Fatal("missing final update for the incomplete character")
	}
	after := e.GetSnapshot()
	if after.Screen != "A\ufffd  " || after.RawTail != "A\ufffd" || after.Cursor.X != 2 {
		t.Fatalf("after end of stream: screen %q, tail %q, cursor %+v", after.Screen, after.RawTail, after.Cursor)
	}
	if e.Finish() || e.RawTail() != after.RawTail || e.GetSnapshot().ScreenHash != after.ScreenHash {
		t.Fatal("finishing twice changed the output")
	}
}

// The ordinary transport matches the pyte stream corpus. A worker must
// instead discard an entire DCS, including when split between reads.
func TestWorkerControlsAreScopedToTheWorker(t *testing.T) {
	for worker, want := range map[bool]string{false: "AdataB", true: "AB"} {
		e := NewWithEncoding(8, 1, "", UTF8)
		e.Screen().WorkerMode = worker
		for _, b := range []byte("A\x1bPdata\x1b\\B") {
			e.Process([]byte{b})
		}
		if got := strings.TrimSpace(e.GetSnapshot().Screen); got != want {
			t.Errorf("worker mode %t: got %q, want %q", worker, got, want)
		}
	}
}
