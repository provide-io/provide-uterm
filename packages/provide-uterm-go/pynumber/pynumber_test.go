//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pynumber

import (
	"errors"
	"math"
	"strconv"
	"strings"
	"testing"
	"unicode"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestRoundCorpus replays pyround_golden, to the last bit.
func TestRoundCorpus(t *testing.T) {
	var corpus struct {
		Cases []struct {
			Name       string
			Places     int    `json:"ndigits"`
			ValueHex   string `json:"value_hex"`
			RoundedHex string `json:"rounded_hex"`
		}
	}
	sharedcorpus.Read(t, "pyround", &corpus)
	for _, row := range corpus.Cases {
		value, _ := strconv.ParseFloat(row.ValueHex, 64)
		want, err := strconv.ParseFloat(row.RoundedHex, 64)
		if got := Round(value, row.Places); err != nil || math.Float64bits(got) != math.Float64bits(want) {
			t.Errorf("%s: %x, want %x, %v", row.Name, got, want, err)
		}
	}
	if len(corpus.Cases) < 38 {
		t.Errorf("%d rows", len(corpus.Cases))
	}
}

// TestDigitsCorpus replays pystr_golden § decimal_ranges: the digits of all scripts, each
// block of which goes from 0 to 9.
func TestDigitsCorpus(t *testing.T) {
	var corpus struct {
		Ranges [][2]rune `json:"decimal_ranges"`
		Count  int       `json:"decimal_count"`
	}
	sharedcorpus.Read(t, "pystr", &corpus)
	count := 0
	for _, block := range corpus.Ranges {
		for r := block[0]; r <= block[1]; r++ {
			count++
			if number, err := Int(string(r)); err != nil || number != int(r-block[0])%10 {
				t.Errorf("%U: %d %v", r, number, err)
			}
		}
	}
	if count != corpus.Count || count < 680 {
		t.Errorf("%d digits", count)
	}
}

func TestInt(t *testing.T) {
	for text, want := range map[string]int{
		"7": 7, "-7": -7, "+7": 7, " 12\n": 12, "\x1c5\u3000": 5, "1_000": 1000, "\u0663\u0660": 30, "007": 7,
	} {
		if number, err := Int(text); err != nil || number != want {
			t.Errorf("%q: %d %v", text, number, err)
		}
	}
	for _, text := range []string{"", " ", "-", "+ 7", "+-7", "_1", "1_", "1__0", "1.5", "0x10", "\u00b2", "seven"} {
		if number, err := Int(text); !errors.Is(err, errNoNumber) || number != 0 {
			t.Errorf("%q: %d %v", text, number, err)
		}
	}
	if number, err := Int("-" + strings.Repeat("9", 30)); !errors.Is(err, strconv.ErrRange) || number != math.MinInt {
		t.Errorf("%d %v", number, err)
	}
	if !IsSpace('\x1f') || IsSpace('\x1b') || !IsSpace(unicode.MaxLatin1-0x7a) {
		t.Error("what space is")
	}
}
