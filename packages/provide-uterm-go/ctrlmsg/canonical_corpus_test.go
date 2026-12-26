//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package ctrlmsg

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestCanonicalCorpus replays pyjson_golden, the text that is hashed and compared. What it
// says of text without escapes and in the order of its writing nothing asks for here.
func TestCanonicalCorpus(t *testing.T) {
	var corpus struct {
		Portable []struct {
			Value     json.RawMessage
			Canonical string
		}
		Wire []struct{ Raw, Canonical string }
	}
	sharedcorpus.Read(t, "pyjson", &corpus)
	if len(corpus.Portable) == 0 || len(corpus.Wire) == 0 {
		t.Fatal("no rows")
	}
	check := func(raw, want string) {
		t.Helper()
		decoder := json.NewDecoder(strings.NewReader(raw))
		decoder.UseNumber()
		var value any
		if err := decoder.Decode(&value); err != nil {
			t.Fatal(err)
		}
		if got, err := CanonicalJSON(value); err != nil || got != want {
			t.Errorf("%s: %s, %v, want %s", raw, got, err, want)
		}
	}
	for _, row := range corpus.Portable {
		check(string(row.Value), row.Canonical)
	}
	for _, row := range corpus.Wire {
		check(row.Raw, row.Canonical)
	}
}
