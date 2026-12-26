//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package boundedjson

import (
	"encoding/json"
	"errors"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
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

// TestTextsCorpus replays jsonnesting_golden § texts.
func TestTextsCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "jsonnesting_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Limits struct{ Other int }
		Texts  []struct {
			Name, Text string
			Limit      int
			OK         bool
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Texts) == 0 || corpus.Limits.Other != MaxDepth {
		t.Fatalf("%d texts, %+v, %v", len(corpus.Texts), corpus.Limits, err)
	}
	for _, row := range corpus.Texts {
		if got := Within(row.Text, row.Limit); got != row.OK {
			t.Errorf("%s: within %d is %v", row.Name, row.Limit, got)
		}
	}
}
