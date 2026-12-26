//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import (
	"encoding/json"
	"errors"
	"os"
	"regexp"
	"strings"
	"testing"
)

type row struct {
	Pattern, Flags string
	Safe           bool
	Error          string
}

func corpus(t *testing.T) map[string][]row {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/pattern_safety_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var sections map[string]json.RawMessage
	if err := json.Unmarshal(raw, &sections); err != nil {
		t.Fatal(err)
	}
	all := map[string][]row{}
	for _, name := range []string{"patterns", "prompts", "random"} {
		var rows []row
		if err := json.Unmarshal(sections[name], &rows); err != nil || len(rows) == 0 {
			t.Fatalf("%s: %d rows, %v", name, len(rows), err)
		}
		all[name] = rows
	}
	return all
}

// TestCorpus replays all of pattern_safety_golden: the same patterns are refused, and
// for the same reason. What the engine here does not know is refused besides.
func TestCorpus(t *testing.T) {
	refused := 0
	for name, rows := range corpus(t) {
		for _, one := range rows {
			_, err := Compile(one.Pattern, 256)
			if one.Flags == "im" {
				_, err = CompileGuard(one.Pattern, 256)
			}
			if one.Safe && err != nil && regexpRefuses(one.Pattern) && err.Error() == "not a valid regex" {
				refused++
				continue
			}
			if said := errorText(err); said != one.Error || (err == nil) != one.Safe {
				t.Errorf("%s: %q (%s): %q, want %q", name, one.Pattern, one.Flags, said, one.Error)
			}
		}
	}
	t.Logf("%d patterns are for another engine", refused)
}

func regexpRefuses(pattern string) bool {
	_, err := regexp.Compile(pattern)
	return err != nil
}

func errorText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func TestAPatternMayBeSoLong(t *testing.T) {
	if _, err := Compile(strings.Repeat("é", 20), 20); err != nil {
		t.Error(err)
	}
	if _, err := Compile(strings.Repeat("é", 21), 20); errorText(err) != "longer than 20 characters" {
		t.Error(err)
	}
}

func TestARefusalSaysWhy(t *testing.T) {
	_, err := CompileGuard("(a+)+", 20)
	if !errors.Is(err, ErrCostly) {
		t.Error(err)
	}
	_, err = Compile("(", 20)
	if errorText(err) != "not a valid regex" ||
		errorText(errors.Unwrap(err)) != "missing ), unterminated subpattern at position 0" {
		t.Error(err, errors.Unwrap(err))
	}
	// Python says this one itself, and not that the pattern is wrong.
	if _, err = Compile("(?a)(?u)a", 20); errorText(err) != "ASCII and UNICODE flags are incompatible" {
		t.Error(err)
	}
	if _, err = CompileGuard("[a-é]+[ñ-ü]*x", 20); !errors.Is(err, ErrCostly) {
		t.Error(err)
	}
	// The iota is a letter, and also a mark below others, which is none.
	if _, err = CompileGuard("^\u0345*\u03b9*$", 20); err != nil {
		t.Error(err)
	}
}

func TestAGuardLooksAtTheEndOfTheScreen(t *testing.T) {
	for _, row := range []struct {
		pattern, screen string
		found           bool
	}{
		{"READY", "one\nready", true},
		{"^ready$", "one\nready\ntwo", true},
		{"é", "é" + strings.Repeat("ü", MaxSearchedChars-1), true},
		{"é", "é" + strings.Repeat("ü", MaxSearchedChars), false},
		{"^ü", "é" + strings.Repeat("ü", MaxSearchedChars), false},
		{"^ü", "\n" + strings.Repeat("ü", MaxSearchedChars), true},
		{"^$|B", strings.Repeat("a", 2*MaxSearchedChars) + "b", true},
	} {
		guard, err := CompileGuard(row.pattern, 200)
		if err != nil {
			t.Fatal(err)
		}
		if found := guard.IsOn(row.screen); found != row.found {
			t.Errorf("%q on %d bytes: %v", row.pattern, len(row.screen), found)
		}
	}
}
