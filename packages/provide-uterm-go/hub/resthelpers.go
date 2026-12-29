//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/patterns"
)

// maxExpectRegexLen is the maximum allowed prompt-guard regex length. Port of
// rest_helpers.MAX_EXPECT_REGEX_LEN.
const maxExpectRegexLen = 200

// PromptRegexError is returned when a prompt guard regex is invalid, unsafe, or
// too long. Port of rest_helpers.PromptRegexError. Kind is one of "too_long",
// "unsafe", "invalid".
type PromptRegexError struct {
	Message string
	Kind    string
}

func (e *PromptRegexError) Error() string { return e.Message }

// extractPromptID pulls prompt_detected.prompt_id from a snapshot, or "" when
// absent/malformed. Port of rest_helpers.extract_prompt_id (Go "" == Python None).
func extractPromptID(snapshot map[string]any) string {
	if len(snapshot) == 0 {
		return ""
	}
	prompt, ok := snapshot["prompt_detected"].(map[string]any)
	if !ok {
		return ""
	}
	value, ok := prompt["prompt_id"].(string)
	if ok && value != "" {
		return value
	}
	return ""
}

// compileExpectRegex compiles what a guarded send waits for on the screen, or returns a
// *PromptRegexError. Port of rest_helpers.compile_expect_regex, with the flags that
// _compile_guard_regex gives it. An empty regex returns (nil, nil).
func compileExpectRegex(expectRegex string) (*patterns.Guard, error) {
	if expectRegex == "" {
		return nil, nil
	}
	guard, err := patterns.CompileGuard(expectRegex, maxExpectRegexLen)
	if err != nil {
		return nil, newPromptRegexError(expectRegex, err)
	}
	return guard, nil
}

// CompileErrorPattern compiles the error_pattern of a fan-out group, which is bounded
// like what a guarded send waits for, or returns a *PromptRegexError.
func CompileErrorPattern(pattern string) (*regexp.Regexp, error) {
	if pattern == "" {
		return nil, nil
	}
	compiled, err := patterns.Compile(pattern, maxExpectRegexLen)
	if err != nil {
		return nil, newPromptRegexError(pattern, err)
	}
	return compiled, nil
}

// newPromptRegexError puts the refusal of a pattern in the reference's words, with what
// the parser said, which is where the mistake is.
func newPromptRegexError(pattern string, err error) *PromptRegexError {
	if utf8.RuneCountInString(pattern) > maxExpectRegexLen {
		return &PromptRegexError{Message: "expect_regex too long", Kind: "too_long"}
	}
	if errors.Is(err, patterns.ErrCostly) {
		return &PromptRegexError{Message: "unsafe expect_regex: " + err.Error(), Kind: "unsafe"}
	}
	if said := errors.Unwrap(err); said != nil {
		err = said
	}
	return &PromptRegexError{Message: "invalid expect_regex: " + err.Error(), Kind: "invalid"}
}

// snapshotMatches reports whether snapshot satisfies the prompt-id and/or regex
// guard. Port of rest_helpers.snapshot_matches.
func snapshotMatches(snapshot map[string]any, expectPromptID string, expectRegex *patterns.Guard) bool {
	if snapshot == nil {
		return false
	}
	if expectPromptID != "" && extractPromptID(snapshot) != expectPromptID {
		return false
	}
	return expectRegex == nil || expectRegex.IsOn(toStr(snapshot["screen"]))
}

// toStr coerces a value to the string form Python's str() would produce for the
// inputs the ported code encounters: a string is returned verbatim, a missing
// (nil) value yields "", and anything else is fmt.Sprint'd.
func toStr(v any) string {
	if v == nil {
		return ""
	}
	if s, ok := v.(string); ok {
		return s
	}
	return fmt.Sprint(v)
}

// coerceFloat coerces an int/float value to float64, returning def otherwise.
// json.Number is handled because controlchannel decodes wire numbers into it
// (preserving the int/float text form for signature-faithful round-trips).
func coerceFloat(v any, def float64) float64 {
	switch n := v.(type) {
	case float64:
		return n
	case int:
		return float64(n)
	case int64:
		return float64(n)
	case json.Number:
		f, err := n.Float64()
		if err != nil {
			return def
		}
		return f
	default:
		return def
	}
}
