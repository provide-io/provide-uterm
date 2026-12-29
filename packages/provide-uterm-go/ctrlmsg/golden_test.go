//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package ctrlmsg

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
)

// builderGoldenCalls maps each golden case name to the Go builder output that
// must be semantically equal to the Python builder's output.
func builderGoldenCalls(t *testing.T) map[string]map[string]any {
	t.Helper()
	must := func(m map[string]any, err error) map[string]any {
		if err != nil {
			t.Fatalf("builder error: %v", err)
		}
		return m
	}
	p := func(v int) *int { return &v }
	s := func(v string) *string { return &v }

	return map[string]map[string]any{
		"session_token_min":         must(MakeSessionToken("tok-abc", nil)),
		"session_token_player":      must(MakeSessionToken("tok-xyz", p(42))),
		"session_token_player_zero": must(MakeSessionToken("tok", p(0))),
		"resume_min":                must(MakeResume("resume-tok", nil)),
		"resume_player":             must(MakeResume("resume-tok", p(15))),
		"resume_ok":                 MakeResumeOk(),
		"resume_failed_none":        MakeResumeFailed(nil),
		"resume_failed_reason":      MakeResumeFailed(s("token expired")),
		"resume_failed_empty":       MakeResumeFailed(s("")),
		"link_single":               must(MakeLinkPatterns([]map[string]any{{"pattern": `\bsector\b`, "action": "cmd"}})),
		"link_multi": must(MakeLinkPatterns([]map[string]any{
			{"pattern": "alpha", "action": "cmd"},
			{"pattern": "beta", "action": "url"},
			{"pattern": "gamma", "action": "key"},
		})),
		"link_all_optional": must(MakeLinkPatterns([]map[string]any{{
			"pattern": `\d+`, "action": "url", "id": "p.num", "flags": "gi", "group": 1,
			"payload": "https://example.com/", "hover": "Open link", "class": "external-link",
		}})),
		"link_line_contains": must(MakeLinkPatterns([]map[string]any{
			{"pattern": `\((\d+)\)`, "action": "cmd", "line_contains": "Warps to Sector"},
		})),
		"link_empty":      must(MakeLinkPatterns([]map[string]any{})),
		"presence_min":    MakePresenceUpdate("u1", nil),
		"presence_fields": MakePresenceUpdate("u2", map[string]any{"scroll_line": 42, "cursor_col": 10}),
	}
}

func TestBuilderGoldenAgainstPython(t *testing.T) {
	raw, err := os.ReadFile("testdata/builder_golden.json")
	if err != nil {
		t.Fatalf("read builder golden: %v", err)
	}
	var golden map[string]json.RawMessage
	if err := json.Unmarshal(raw, &golden); err != nil {
		t.Fatalf("parse builder golden: %v", err)
	}
	calls := builderGoldenCalls(t)
	if len(golden) != len(calls) {
		t.Fatalf("golden has %d cases, Go table has %d", len(golden), len(calls))
	}
	for name, goMap := range calls {
		t.Run(name, func(t *testing.T) {
			rawGolden, ok := golden[name]
			if !ok {
				t.Fatalf("golden case %q missing", name)
			}
			var want map[string]any
			if err := json.Unmarshal(rawGolden, &want); err != nil {
				t.Fatalf("parse golden: %v", err)
			}
			// Round-trip the Go map through JSON so number types normalise to
			// float64 on both sides, making the compare key-order- and
			// int/float-representation-insensitive.
			goJSON, err := json.Marshal(goMap)
			if err != nil {
				t.Fatalf("marshal go map: %v", err)
			}
			var got map[string]any
			if err := json.Unmarshal(goJSON, &got); err != nil {
				t.Fatalf("parse go map: %v", err)
			}
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("mismatch:\n  go:     %s\n  python: %s", goJSON, rawGolden)
			}
		})
	}
}
