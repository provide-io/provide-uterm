//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"bytes"
	"encoding/json"
	"reflect"
	"testing"
)

// TestFieldValuesCorpus replays configloader_golden.json: a value of the wrong type
// is refused, unless it spells the right one.
func TestFieldValuesCorpus(t *testing.T) {
	var corpus struct {
		Rows []struct {
			Section, Field string
			Value, Becomes any
			Accepted       bool
		} `json:"field_values"`
	}
	decoder := json.NewDecoder(bytes.NewReader(sharedCorpus(t, "configloader_golden.json")))
	decoder.UseNumber()
	if err := decoder.Decode(&corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		if row.Field == "connector_type" && row.Value == "x" {
			continue // taken where no connector is registered; here, as on the reference's server, the known ones are
		}
		section := map[string]any{row.Field: fromJSONNumbers(t, row.Value)}
		given := map[string]any{row.Section: section}
		if row.Section == "sessions" {
			if row.Field != "session_id" {
				section["session_id"] = "s1"
			}
			given[row.Section] = []any{section}
		}
		cfg, err := ConfigFromMapping(given)
		if (err == nil) != row.Accepted {
			t.Errorf("%s.%s = %#v: %v", row.Section, row.Field, row.Value, err)
		}
		if err != nil || !row.Accepted {
			continue
		}
		var read map[string]any
		text, err := json.Marshal(cfg)
		if err == nil {
			err = json.Unmarshal(text, &read)
		}
		if err != nil {
			t.Fatal(err)
		}
		if row.Section == "sessions" {
			read[row.Section] = read[row.Section].([]any)[0]
		}
		want, _ := json.Marshal(row.Becomes)
		var becomes any
		_ = json.Unmarshal(want, &becomes)
		if got := read[row.Section].(map[string]any)[row.Field]; !reflect.DeepEqual(got, becomes) {
			t.Errorf("%s.%s = %#v becomes %#v, want %#v", row.Section, row.Field, row.Value, got, becomes)
		}
	}
}
