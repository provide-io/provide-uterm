//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"encoding/json"
	"maps"
	"os"
	"slices"
	"testing"
)

// iacOutcome is all a client's byte stream leads to.
type iacOutcome struct {
	Cleaned   string            `json:"cleaned"`
	Reply     string            `json:"reply"`
	Term      string            `json:"term"`
	Env       map[string]string `json:"env"`
	Done      bool              `json:"done"`
	Colormode string            `json:"colormode"`
}

func feedIAC(chunks ...[]byte) iacOutcome {
	neg := NewIacNegotiator()
	neg.StartBytes()
	var reply, cleaned []byte
	for _, chunk := range chunks {
		r, c := neg.Feed(chunk)
		reply, cleaned = append(reply, r...), append(cleaned, c...)
	}
	return iacOutcome{
		latin1Text(cleaned), latin1Text(reply), neg.Term, neg.Env, neg.Done(), neg.DerivedColormode(),
	}
}

func sameIACOutcome(a, b iacOutcome) bool {
	return a.Cleaned == b.Cleaned && a.Reply == b.Reply && a.Term == b.Term &&
		a.Done == b.Done && a.Colormode == b.Colormode && maps.Equal(a.Env, b.Env)
}

// TestIACStreamsHoweverTheyAreCut replays the streams recorded from Python by
// packages/provide-uterm-ts/testdata/gen_iac_golden.py, whole, cut in two at
// every byte, and one byte at a time. TCP puts a read's end anywhere, so all
// must lead to the whole stream's outcome. The corpus's own "chunked" rows are
// left out: they record a terminator the reference loses when it is cut.
func TestIACStreamsHoweverTheyAreCut(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/iac_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Streams []struct {
			iacOutcome
			Name    string `json:"name"`
			Chunked bool   `json:"chunked"`
			Stream  string `json:"stream"`
		} `json:"streams"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	replayed := 0
	for _, c := range corpus.Streams {
		if c.Chunked {
			continue
		}
		replayed++
		var stream []byte
		for _, r := range c.Stream {
			stream = append(stream, byte(r))
		}
		if got := feedIAC(stream); !sameIACOutcome(got, c.iacOutcome) {
			t.Errorf("%s: %+v, Python %+v", c.Name, got, c.iacOutcome)
		}
		for cut := range stream {
			if got := feedIAC(stream[:cut], stream[cut:]); !sameIACOutcome(got, c.iacOutcome) {
				t.Errorf("%s cut at %d: %+v, want %+v", c.Name, cut, got, c.iacOutcome)
			}
		}
		if got := feedIAC(slices.Collect(slices.Chunk(stream, 1))...); !sameIACOutcome(got, c.iacOutcome) {
			t.Errorf("%s byte by byte: %+v, want %+v", c.Name, got, c.iacOutcome)
		}
	}
	if replayed == 0 {
		t.Fatal("empty IAC corpus")
	}
}
