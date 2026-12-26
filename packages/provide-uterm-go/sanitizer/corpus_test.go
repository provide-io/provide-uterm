//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sanitizer

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestSanitizerCorpus replays sanitizer_golden: what is typed for the keys somebody wrote.
func TestSanitizerCorpus(t *testing.T) {
	type row struct {
		Raw, Keys, Out string
		MaxBytes       int `json:"max_bytes"`
	}
	var corpus struct{ Prepare, Sanitize, Unescape []row }
	sharedcorpus.Read(t, "sanitizer", &corpus)
	for name, section := range map[string]struct {
		rows []row
		do   func(row) string
	}{
		"prepare":  {corpus.Prepare, func(r row) string { return PrepareKeystrokes(r.Raw, r.MaxBytes) }},
		"sanitize": {corpus.Sanitize, func(r row) string { return SanitizeKeystrokes(r.Keys, r.MaxBytes) }},
		"unescape": {corpus.Unescape, func(r row) string { return UnescapeKeys(r.Raw) }},
	} {
		if len(section.rows) == 0 {
			t.Errorf("%s: no rows", name)
		}
		for _, r := range section.rows {
			if got := section.do(r); got != r.Out {
				t.Errorf("%s %+v: %q", name, r, got)
			}
		}
	}
}
