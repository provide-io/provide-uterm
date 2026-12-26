//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import (
	"encoding/json"
	"fmt"
	"maps"
	"math"
	"slices"
	"strconv"
	"strings"
	"unicode"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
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
		case unicode.IsPrint(c):
			b.WriteRune(c)
		case c < 0x100:
			fmt.Fprintf(&b, `\x%02x`, c)
		case c < 0x10000:
			fmt.Fprintf(&b, `\u%04x`, c)
		default:
			fmt.Fprintf(&b, `\U%08x`, c)
		}
	}
	b.WriteRune(quote)
	return b.String()
}

// PyStr writes a decoded JSON value as str() does.
func PyStr(value any) string {
	if text, is := value.(string); is {
		return text
	}
	return PyRepr(value)
}

// PyRepr writes a decoded JSON value as repr() does, the entries of an object by their
// names. A float64 that is whole stands for the whole number that a decoder made it of,
// as nearly every one is; one that keeps a [json.Number] tells the two apart.
func PyRepr(value any) string {
	switch v := value.(type) {
	case nil:
		return "None"
	case bool:
		if v {
			return "True"
		}
		return "False"
	case string:
		return PyStrRepr(v)
	case json.Number:
		return numberRepr(v)
	case float64:
		if v == math.Trunc(v) && math.Abs(v) < 1<<53 {
			return strconv.FormatInt(int64(v), 10)
		}
		return pynumber.Repr(v)
	case []any:
		items := make([]string, len(v))
		for i, item := range v {
			items[i] = PyRepr(item)
		}
		return "[" + strings.Join(items, ", ") + "]"
	case map[string]any:
		entries := make([]string, 0, len(v))
		for _, key := range slices.Sorted(maps.Keys(v)) {
			entries = append(entries, PyStrRepr(key)+": "+PyRepr(v[key]))
		}
		return "{" + strings.Join(entries, ", ") + "}"
	}
	return fmt.Sprint(value)
}

// numberRepr is number as the reference has it once it was read: a float if it has a
// fraction or an exponent, however it was written.
func numberRepr(number json.Number) string {
	if !strings.ContainsAny(string(number), ".eE") {
		return string(number)
	}
	read, _ := number.Float64() // too large is infinite, there too
	return pynumber.Repr(read)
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
	return strings.TrimFunc(s, pynumber.IsSpace)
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
