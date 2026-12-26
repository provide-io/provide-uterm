//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import (
	"bytes"
	"encoding/json"
	"math"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestPyStrValueCorpus replays pystrvalue_golden: how str() and repr() write a value.
func TestPyStrValueCorpus(t *testing.T) {
	var corpus struct {
		Values []struct {
			Name  string
			Value json.RawMessage
			Text  string
		}
		Reprs   []struct{ Name, Text, Repr string }
		Special map[string]string
	}
	sharedcorpus.Read(t, "pystrvalue", &corpus)
	numbers := map[string]float64{"nan": math.NaN(), "inf": math.Inf(1), "-inf": math.Inf(-1), "-0.0": math.Copysign(0, -1)}
	for name, want := range corpus.Special {
		sharedcorpus.Same(t, name, pynumber.Repr(numbers[name]), want)
	}
	for _, row := range corpus.Values {
		if row.Text == "inf" || row.Text == "-inf" || row.Text == "nan" {
			continue // among the special, and in no JSON
		}
		sharedcorpus.Same(t, row.Name, PyStr(numbered(t, row.Value)), row.Text)
	}
	for _, row := range corpus.Reprs {
		sharedcorpus.Same(t, row.Name, PyRepr(row.Text), row.Repr)
	}
	// What a decoder made of a number that it did not keep, and what is in no JSON.
	for want, value := range map[string]any{"1": 1.0, "2.5": 2.5, "1e+20": 1e20, "7": 7, "inf": numbered(t, []byte("1e999"))} {
		sharedcorpus.Same(t, "decoded", PyStr(value), want)
	}
	sharedcorpus.Same(t, "not to be seen", PyRepr("\u00a0\u200b\u2028\U000e0001é"), `'\xa0\u200b\u2028\U000e0001é'`)
}

// numbered decodes text with its numbers as they are written.
func numbered(t *testing.T, text []byte) any {
	t.Helper()
	var value any
	decoder := json.NewDecoder(bytes.NewReader(text))
	decoder.UseNumber()
	if err := decoder.Decode(&value); err != nil {
		t.Fatal(err)
	}
	return value
}
