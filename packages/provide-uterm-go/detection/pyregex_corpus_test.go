//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package detection

import (
	"testing"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestEscapeCorpus replays pyescape_golden. Text is UTF-8 here already, and has no halves of
// a character, so there is nothing to encode.
func TestEscapeCorpus(t *testing.T) {
	var corpus struct {
		Escape []struct{ Name, Value, Escaped string }
	}
	sharedcorpus.Read(t, "pyescape", &corpus)
	if len(corpus.Escape) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Escape {
		if got := pyRegexEscape(row.Value); got != row.Escaped {
			t.Errorf("%s: %q, want %q", row.Name, got, row.Escaped)
		}
	}
}

// TestSearchCorpus replays pysearch_golden: where a prompt's expression matches.
func TestSearchCorpus(t *testing.T) {
	var corpus struct {
		Cases []struct {
			Name, Pattern, Subject string
			IgnoreCase             bool `json:"ignore_case"`
			Matched                bool
			Start                  *int
			Text                   *string
		}
		Invalid []struct{ Name, Pattern string }
	}
	sharedcorpus.Read(t, "pysearch", &corpus)
	if len(corpus.Cases) == 0 || len(corpus.Invalid) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Cases {
		flags := "m"
		if row.IgnoreCase {
			flags = "mi"
		}
		expression, err := compilePyRegex(row.Pattern, flags)
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		at := expression.FindStringIndex(row.Subject)
		if (at != nil) != row.Matched {
			t.Errorf("%s: at %v", row.Name, at)
		} else if at != nil && (utf8.RuneCountInString(row.Subject[:at[0]]) != *row.Start || row.Subject[at[0]:at[1]] != *row.Text) {
			t.Errorf("%s: at %v, want %d", row.Name, at, *row.Start)
		}
	}
	for _, row := range corpus.Invalid {
		if _, err := compilePyRegex(row.Pattern, "m"); err == nil {
			t.Errorf("%s: taken", row.Name)
		}
	}
}
