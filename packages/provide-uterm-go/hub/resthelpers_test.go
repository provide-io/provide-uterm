//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"errors"
	"os"
	"testing"
)

func TestExtractPromptID(t *testing.T) {
	mustEqual(t, extractPromptID(nil), "", "nil snapshot")
	mustEqual(t, extractPromptID(map[string]any{}), "", "empty snapshot")
	mustEqual(t, extractPromptID(map[string]any{"prompt_detected": "notdict"}), "", "non-dict prompt")
	mustEqual(t, extractPromptID(map[string]any{"prompt_detected": map[string]any{}}), "", "no prompt_id")
	mustEqual(t, extractPromptID(map[string]any{"prompt_detected": map[string]any{"prompt_id": ""}}), "", "empty prompt_id")
	mustEqual(t, extractPromptID(map[string]any{"prompt_detected": map[string]any{"prompt_id": 42}}), "", "non-string prompt_id")
	mustEqual(t, extractPromptID(map[string]any{"prompt_detected": map[string]any{"prompt_id": "menu"}}), "menu", "valid")
}

// TestRestHelpersCorpus replays rest_helpers_golden: what a snapshot says about the
// prompt, which guards it satisfies, and which patterns are refused with what words.
func TestRestHelpersCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/rest_helpers_golden.json")
	mustTrue(t, err == nil, "the corpus is there")
	var golden struct {
		MaxLen    int `json:"max_expect_regex_len"`
		PromptIDs []struct {
			Name     string
			Snapshot map[string]any
			PromptID string `json:"prompt_id"`
		} `json:"prompt_ids"`
		Matches []struct {
			Name           string
			Snapshot       map[string]any
			ExpectPromptID string `json:"expect_prompt_id"`
			ExpectRegex    string `json:"expect_regex"`
			Matched        bool
		}
		Compiles []struct {
			Name, Pattern, Kind, Message string
			OK                           bool
			IsNone                       bool `json:"is_none"`
		}
	}
	mustTrue(t, json.Unmarshal(raw, &golden) == nil, "the corpus is JSON")
	mustTrue(t, len(golden.PromptIDs) > 0 && len(golden.Matches) > 0 && len(golden.Compiles) > 0, "rows")
	mustEqual(t, maxExpectRegexLen, golden.MaxLen, "how long a pattern may be")
	for _, row := range golden.PromptIDs {
		mustEqual(t, extractPromptID(row.Snapshot), row.PromptID, row.Name)
	}
	for _, row := range golden.Matches {
		guard, err := compileExpectRegex(row.ExpectRegex)
		if row.ExpectRegex == `^\.{8192}` {
			// The engine repeats nothing so often. TestAGuardLooksAtTheEndOfTheScreen
			// in patterns has the same with another pattern.
			mustTrue(t, err != nil, row.Name)
			continue
		}
		mustTrue(t, err == nil, row.Name)
		mustEqual(t, snapshotMatches(row.Snapshot, row.ExpectPromptID, guard), row.Matched, row.Name)
	}
	for _, row := range golden.Compiles {
		guard, err := compileExpectRegex(row.Pattern)
		if row.OK {
			mustTrue(t, err == nil && (guard == nil) == row.IsNone, row.Name)
			continue
		}
		var refused *PromptRegexError
		mustTrue(t, errors.As(err, &refused), row.Name)
		mustEqual(t, refused.Kind+": "+refused.Message, row.Kind+": "+row.Message, row.Name)
	}
}

// The pattern of a fan-out group is bounded like a guard, but is case-sensitive.
func TestErrorPatternsAreBoundedLikeGuards(t *testing.T) {
	none, err := CompileErrorPattern("")
	mustTrue(t, none == nil && err == nil, "no pattern")
	found, err := CompileErrorPattern("ERROR")
	mustTrue(t, err == nil && found.MatchString("an ERROR") && !found.MatchString("an error"), "a pattern")
	_, err = CompileErrorPattern("(?a)(?u)a")
	mustTrue(t, err != nil && err.Error() == "invalid expect_regex: ASCII and UNICODE flags are incompatible", "refused")
}

func TestSnapshotMatches(t *testing.T) {
	mustFalse(t, snapshotMatches(nil, "", nil), "nil")

	snap := map[string]any{"prompt_detected": map[string]any{"prompt_id": "menu"}, "screen": "Menu here"}
	mustTrue(t, snapshotMatches(snap, "menu", nil), "prompt id match")
	mustFalse(t, snapshotMatches(snap, "other", nil), "prompt id mismatch")

	re, _ := compileExpectRegex("menu")
	mustTrue(t, snapshotMatches(snap, "", re), "regex match on screen")
	reNo, _ := compileExpectRegex("WONTMATCH")
	mustFalse(t, snapshotMatches(snap, "", reNo), "regex no match")

	// No screen key -> "" -> regex must not match a non-empty pattern.
	mustFalse(t, snapshotMatches(map[string]any{}, "", reNo), "empty screen")
}

func TestToStr(t *testing.T) {
	mustEqual(t, toStr(nil), "", "nil -> empty")
	mustEqual(t, toStr("hi"), "hi", "string passthrough")
	mustEqual(t, toStr(42), "42", "int stringified")
}

func TestCoerceFloat(t *testing.T) {
	mustEqual(t, coerceFloat(1.5, 0), 1.5, "float")
	mustEqual(t, coerceFloat(3, 0), 3.0, "int")
	mustEqual(t, coerceFloat(int64(4), 0), 4.0, "int64")
	mustEqual(t, coerceFloat("x", 9), 9.0, "default for non-numeric")
	mustEqual(t, coerceFloat(nil, 7), 7.0, "default for nil")
	// controlchannel UseNumber path
	mustEqual(t, coerceFloat(json.Number("2.5"), 0), 2.5, "json.Number")
	mustEqual(t, coerceFloat(json.Number("nope"), 8), 8.0, "bad json.Number")
}

// TestFrameToMapEncodeError covers the EncodeFrame failure arm.
func TestFrameToMapEncodeError(t *testing.T) {
	if _, err := frameToMap(42); err == nil {
		t.Fatal("frameToMap(42) should fail")
	}
}

func TestCoerceSeq(t *testing.T) {
	mustEqual(t, coerceSeq(map[string]any{}), 0, "missing -> 0")
	mustEqual(t, coerceSeq(map[string]any{"seq": 5}), 5, "int")
	mustEqual(t, coerceSeq(map[string]any{"seq": int64(6)}), 6, "int64")
	mustEqual(t, coerceSeq(map[string]any{"seq": 7.0}), 7, "float")
	mustEqual(t, coerceSeq(map[string]any{"seq": "x"}), 0, "non-numeric -> 0")
}

func TestPromptRegexErrorString(t *testing.T) {
	e := &PromptRegexError{Message: "boom", Kind: "invalid"}
	mustEqual(t, e.Error(), "boom", "error string")
}
