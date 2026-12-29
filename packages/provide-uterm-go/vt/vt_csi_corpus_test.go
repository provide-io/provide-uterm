//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vt

import (
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"testing"
)

// csiCorpus is recorded from Python by
// packages/provide-uterm-ts/testdata/gen_vt_csi_golden.py. A row is
// [text, [display, cursor x, cursor y, hidden, underlined cells]].
const csiCorpus = "../../provide-uterm-ts/testdata/vt_csi_golden.json"

// csiCorpusState feeds chunks to a fresh screen and records what the generator does.
func csiCorpusState(cols, rows int, chunks ...string) []any {
	s := NewScreen(cols, rows)
	st := NewStream(s)
	for _, chunk := range chunks {
		st.Feed(chunk)
	}
	display := s.Display()
	for i, row := range display {
		display[i] = strings.TrimRight(row, " ")
	}
	underlined := []any{}
	for y := range rows {
		for x := range cols {
			if s.At(y, x).Underscore {
				underlined = append(underlined, []any{float64(y), float64(x)})
			}
		}
	}
	return []any{
		strings.Join(display, "|"), float64(s.cursor.X), float64(s.cursor.Y), s.cursor.Hidden, underlined,
	}
}

func TestCSIBodiesMatchReference(t *testing.T) {
	raw, err := os.ReadFile(csiCorpus)
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Cols    int      `json:"cols"`
		Rows    int      `json:"rows"`
		Escapes [][2]any `json:"escapes"`
		Records [][2]any `json:"records"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Records) == 0 || len(corpus.Escapes) == 0 {
		t.Fatal("empty CSI corpus")
	}
	check := func(rows [][2]any, prefix string) {
		for _, row := range rows {
			text := prefix + row[0].(string)
			if got := csiCorpusState(corpus.Cols, corpus.Rows, "ab\ncd", text, "XYZ"); !reflect.DeepEqual(got, row[1]) {
				t.Errorf("%q:\n  go:     %v\n  python: %v", text, got, row[1])
			}
		}
	}
	check(corpus.Escapes, "")
	check(corpus.Records, "\x1b[")
}
