//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package boundedjson

import (
	"errors"
	"strings"
	"testing"
)

func TestWithinCountsWhatIsOpen(t *testing.T) {
	for _, row := range []struct {
		text string
		is   int // the depth that it has
	}{
		{``, 0},
		{`7`, 0},
		{`"[[["`, 0},
		{`[]`, 1},
		{`[[],[],{}]`, 2},
		{`{"a":[{"b":1}],"c":{}}`, 3},
		{`{"[{":"}]","a":[]}`, 2},
		{`["\"[[",[]]`, 2},
		{`["\\",[]]`, 2},
		{`["\\\"[",[]]`, 2},
		{`["\`, 1},
		{`[[[`, 3},
		{`]][[[`, 1},
		{strings.Repeat("[", 5000) + strings.Repeat("]", 5000), 5000},
		{strings.Repeat(`{"a":`, 200000), 200000},
	} {
		if !Within(row.text, row.is) || !Within([]byte(row.text), row.is) {
			t.Errorf("%.20s: is not within %d", row.text, row.is)
		}
		if row.is > 0 && Within(row.text, row.is-1) {
			t.Errorf("%.20s: is within %d", row.text, row.is-1)
		}
	}
}

func TestUnmarshalChecksNestingFirst(t *testing.T) {
	text := func(depth int) []byte {
		return []byte(strings.Repeat("[", depth) + strings.Repeat("]", depth))
	}
	var value any
	if err := Unmarshal(text(MaxDepth), &value); err != nil || value == nil {
		t.Errorf("%v, %v", value, err)
	}
	for _, depth := range []int{MaxDepth + 1, 5000, 200000} {
		value = nil
		if err := Unmarshal(text(depth), &value); !errors.Is(err, ErrTooDeep) || value != nil {
			t.Errorf("%d: %v, %v", depth, value, err)
		}
	}
	if err := Unmarshal([]byte("["), &value); err == nil || errors.Is(err, ErrTooDeep) {
		t.Errorf("a text that is no JSON: %v", err)
	}
}
