//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import (
	"strings"
	"unicode"
)

// What \w is, for a character class of a Go pattern, where \w itself knows ASCII
// only.
const (
	// PyWord is \w in Python's re: what str.isalnum accepts, and "_".
	PyWord = `\p{L}\p{N}_`

	// PydanticWord is \w in the pattern of a pydantic model or a FastAPI path
	// parameter, which is that of Rust's regex: the alphabetic characters, marks,
	// decimal digits, connecting punctuation and the two joiners.
	PydanticWord = `\p{L}\p{Nl}\x{24B6}-\x{24E9}\x{1F130}-\x{1F149}\x{1F150}-\x{1F169}\x{1F170}-\x{1F189}` +
		`\p{M}\p{Nd}\p{Pc}\x{200C}\x{200D}`
)

// PyStrRepr quotes s as repr() does: in single quotes, unless it holds a single
// quote and no double quote.
func PyStrRepr(s string) string {
	quote := '\''
	if strings.ContainsRune(s, '\'') && !strings.ContainsRune(s, '"') {
		quote = '"'
	}
	var b strings.Builder
	b.WriteRune(quote)
	for _, c := range s {
		switch {
		case c == quote || c == '\\':
			b.WriteByte('\\')
			b.WriteRune(c)
		case c == '\n':
			b.WriteString(`\n`)
		case c == '\r':
			b.WriteString(`\r`)
		case c == '\t':
			b.WriteString(`\t`)
		case c < 0x20 || c == 0x7f:
			b.WriteString(`\x`)
			b.WriteByte("0123456789abcdef"[c>>4])
			b.WriteByte("0123456789abcdef"[c&15])
		default:
			b.WriteRune(c)
		}
	}
	b.WriteRune(quote)
	return b.String()
}

// isPySpace reports whether r matches Python's re \s (equivalently
// str.isspace) for str patterns. That set is Go's unicode.IsSpace plus the
// information separators U+001C-U+001F (bidirectional classes B/S), which
// lack the Unicode White_Space property and are therefore missed by
// unicode.IsSpace.
func isPySpace(r rune) bool {
	return unicode.IsSpace(r) || (r >= 0x1c && r <= 0x1f)
}

// isPyDigit reports whether r matches Python's re \d for str patterns:
// Unicode decimal digits (category Nd), which is exactly Go's
// unicode.IsDigit.
func isPyDigit(r rune) bool {
	return unicode.IsDigit(r)
}

// PyStrip mirrors Python's str.strip() with no arguments (trims the
// str.isspace character set from both ends).
func PyStrip(s string) string {
	return strings.TrimFunc(s, isPySpace)
}

// isPyLineTerminator reports whether r is one of the line boundaries
// recognized by Python's str.splitlines().
func isPyLineTerminator(r rune) bool {
	switch r {
	case '\n', '\r', '\v', '\f', 0x1c, 0x1d, 0x1e, 0x85, 0x2028, 0x2029:
		return true
	}
	return false
}

// PySplitLines mirrors Python's str.splitlines(): it splits on the full set
// of Python line boundaries (treating "\r\n" as a single boundary), drops
// the terminators, and yields no trailing empty line. An empty string
// yields an empty slice.
func PySplitLines(s string) []string {
	rs := []rune(s)
	lines := []string{}
	start := 0
	for i := 0; i < len(rs); {
		if !isPyLineTerminator(rs[i]) {
			i++
			continue
		}
		lines = append(lines, string(rs[start:i]))
		if rs[i] == '\r' && i+1 < len(rs) && rs[i+1] == '\n' {
			i++
		}
		i++
		start = i
	}
	if start < len(rs) {
		lines = append(lines, string(rs[start:]))
	}
	return lines
}
