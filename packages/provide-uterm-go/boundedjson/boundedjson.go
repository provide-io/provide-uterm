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
	open, inString := 0, false
	for i := 0; i < len(text); i++ {
		char := text[i]
		switch {
		case inString && char == '\\':
			i++ // what is escaped ends no string
		case char == '"':
			inString = !inString
		case inString:
		case char == '[' || char == '{':
			if open++; open > depth {
				return false
			}
		case char == ']' || char == '}':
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
