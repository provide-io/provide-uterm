//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package patterns compiles the patterns that callers give, to choose events by or to
// wait for on a screen. One is taken only if a search for it cannot take long in an
// engine that tries one way after the other. The engine here is not such a one, but a
// pattern that one server takes, the next one takes too. Port of
// provide.uterm.server._patterns.
package patterns

import (
	"errors"
	"fmt"
	"regexp"
	"unicode/utf8"
)

// MaxSearchedChars is the longest text that a pattern is searched for in.
const MaxSearchedChars = 8192

// ErrCostly refuses a pattern that is in order, but may take too long.
var ErrCostly = errors.New("may take too long")

// SyntaxError refuses a pattern that is not in order.
type SyntaxError struct{ Cause error }

func (*SyntaxError) Error() string { return "not a valid regex" }

func (e *SyntaxError) Unwrap() error { return e.Cause }

// Compile compiles a pattern that cannot take long and is no longer than maxLength.
// Its error says what is wrong with any other.
//
// Deviation: the engine has no look ahead or behind, no references, no atomic groups
// and no more than 1000 times, so a pattern with one of them is not in order here.
func Compile(pattern string, maxLength int) (*regexp.Regexp, error) {
	return compile(pattern, maxLength, "", 0)
}

// Guard is what a guarded send waits for on the screen.
type Guard struct {
	// later is pattern for a text that begins with one character too many.
	pattern, later *regexp.Regexp
}

// CompileGuard is Compile for what a guarded send waits for: without regard to case,
// and with ^ and $ at every line.
func CompileGuard(pattern string, maxLength int) (*Guard, error) {
	compiled, err := compile(pattern, maxLength, "(?im)", flagIgnoreCase|flagMultiline)
	if err != nil {
		return nil, err
	}
	return &Guard{compiled, regexp.MustCompile(`\A(?s:.+?)(?im:` + pattern + `)`)}, nil
}

// IsOn reports whether it is found in the last part of screen, where a prompt is.
func (g *Guard) IsOn(screen string) bool {
	begin := len(screen)
	for range MaxSearchedChars {
		_, size := utf8.DecodeLastRuneInString(screen[:begin])
		begin -= size
	}
	if begin == 0 {
		return g.pattern.MatchString(screen)
	}
	// The part begins within a line, though ^ would be found there without the
	// character before.
	_, size := utf8.DecodeLastRuneInString(screen[:begin])
	return g.later.MatchString(screen[begin-size:])
}

func compile(pattern string, maxLength int, prefix string, with flags) (*regexp.Regexp, error) {
	if utf8.RuneCountInString(pattern) > maxLength {
		return nil, fmt.Errorf("longer than %d characters", maxLength)
	}
	parts, read, err := parse(pattern, with)
	if errors.Is(err, errTwoKinds) {
		return nil, err
	}
	if err != nil {
		return nil, &SyntaxError{err}
	}
	if takesLong(parts, read) {
		return nil, ErrCostly
	}
	compiled, err := regexp.Compile(prefix + pattern)
	if err != nil {
		return nil, &SyntaxError{err}
	}
	return compiled, nil
}
