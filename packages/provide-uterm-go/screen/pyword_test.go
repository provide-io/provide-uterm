//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import (
	"regexp"
	"testing"
)

// Python's re and pydantic's patterns differ in what a \w is.
func TestWordCharacters(t *testing.T) {
	inRe, inPydantic := regexp.MustCompile("^["+PyWord+"]$"), regexp.MustCompile("^["+PydanticWord+"]$")
	for _, row := range []struct {
		name, char   string
		re, pydantic bool
	}{
		{"a", "a", true, true},
		{"_", "_", true, true},
		{"9", "9", true, true},
		{"e acute", "\u00e9", true, true},
		{"Cyrillic zhe", "\u0416", true, true},
		{"Chinese middle", "\u4e2d", true, true},
		{"Arabic three", "\u0663", true, true},
		{"Roman four", "\u2163", true, true},
		{"one half", "\u00bd", true, false},
		{"combining acute", "\u0301", false, true},
		{"circled A", "\u24b6", false, true},
		{"squared A", "\U0001f130", false, true},
		{"undertie", "\u203f", false, true},
		{"zero width joiner", "\u200d", false, true},
		{"zero width space", "\u200b", false, false},
		{"space", " ", false, false},
		{"dot", ".", false, false},
		{"hyphen", "-", false, false},
	} {
		if got := inRe.MatchString(row.char); got != row.re {
			t.Errorf("%s in re: %v", row.name, got)
		}
		if got := inPydantic.MatchString(row.char); got != row.pydantic {
			t.Errorf("%s in pydantic: %v", row.name, got)
		}
	}
}
