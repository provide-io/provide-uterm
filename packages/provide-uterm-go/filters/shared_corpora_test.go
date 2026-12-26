//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package filters

import (
	"bytes"
	"encoding/hex"
	"io"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestFiltersCorpus replays filters_golden: how much of a stream belongs to a sequence.
func TestFiltersCorpus(t *testing.T) {
	type row struct {
		Name, Stream, Remaining string
		Consumed                int
	}
	var corpus struct {
		Constants   map[string]byte
		Escape, Iac []row
	}
	sharedcorpus.Read(t, "filters", &corpus)
	sharedcorpus.Same(t, "constants", map[string]byte{
		"IAC": IAC, "DONT": DONT, "DO": DO, "WONT": WONT, "WILL": WILL, "SB": SB, "SE": SE, "ESC": ESC,
	}, corpus.Constants)
	replay := func(rows []row, consume func(io.ByteReader) error) {
		for _, row := range rows {
			stream, err := hex.DecodeString(row.Stream)
			if err != nil {
				t.Fatal(err)
			}
			r := bytes.NewReader(stream)
			if err := consume(r); err != nil {
				t.Errorf("%s: %v", row.Name, err)
			}
			rest, _ := io.ReadAll(r)
			sharedcorpus.Same(t, row.Name, []any{len(stream) - len(rest), hex.EncodeToString(rest)}, []any{row.Consumed, row.Remaining})
		}
	}
	replay(corpus.Escape, ConsumeEscape)
	replay(corpus.Iac, ConsumeIAC)
}
