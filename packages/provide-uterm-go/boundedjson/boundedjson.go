//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package boundedjson reads JSON that somebody else wrote. How deep it nests is
// checked before it is parsed.
package boundedjson

import (
	"encoding/json"
	"errors"
)

// MaxDepth is how many arrays and objects may be inside each other, the outermost
// counted. A control frame has its own, lower limit.
const MaxDepth = 64

// ErrTooDeep reports a text that nests deeper than MaxDepth.
var ErrTooDeep = errors.New("JSON nests too deep")

// Within reports whether at most depth arrays and objects are open at any place of
// text. It counts brackets outside strings, and finds no other fault.
func Within[T string | []byte](text T, depth int) bool {
	open, inString, escaped := 0, false, false
	for i := range len(text) {
		if inString {
			if escaped {
				escaped = false
				continue
			}
			switch text[i] {
			case '\\':
				escaped = true
			case '"':
				inString = false
			}
			continue
		}
		switch text[i] {
		case '"':
			inString = true
		case '[', '{':
			if open++; open > depth {
				return false
			}
		case ']', '}':
			open--
		}
	}
	return true
}

// Unmarshal is [json.Unmarshal] for a text that nests no deeper than MaxDepth.
func Unmarshal(text []byte, into any) error {
	if !Within(text, MaxDepth) {
		return ErrTooDeep
	}
	return json.Unmarshal(text, into)
}
