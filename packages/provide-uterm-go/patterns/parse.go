//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import (
	"fmt"
	"slices"
	"strconv"
	"strings"
	"unicode"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// Python's own reading of a pattern. What a server refuses depends on it: a pattern
// that one server takes, the next one takes too. Port of CPython's re._parser.

// mistake is what is wrong with a pattern, in Python's words. The parser panics with it.
type mistake string

func (m mistake) Error() string { return string(m) }

// errTwoKinds is a mistake that Python does not count as one of the pattern.
const errTwoKinds = mistake("ASCII and UNICODE flags are incompatible")

// parser reads one pattern.
type parser struct {
	text  []rune
	index int
	// next is the character to come, with its backslash if it has one; "" at the end.
	next   string
	flags  flags
	names  map[string]int
	widths []*width // of the groups; nil for one that is still open, and for group 0
	// behind is how many groups there were where a look behind began, or 0.
	behind int
	// references are the groups that conditions ask for by number, which may come later.
	references []reference
}

type reference struct{ number, position int }

// parse reads pattern. The parser it returns knows the flags and groups.
func parse(pattern string, with flags) (parts []part, p *parser, err error) {
	defer func() {
		if caught := recover(); caught != nil {
			err = caught.(mistake)
		}
	}()
	p = &parser{text: []rune(pattern), flags: with, names: map[string]int{}, widths: []*width{nil}}
	p.advance()
	parts = p.ways(with&flagVerbose != 0, 0)
	if p.flags&flagASCII != 0 && p.flags&flagUnicode != 0 {
		panic(errTwoKinds)
	}
	if p.next != "" {
		p.fail("unbalanced parenthesis", 0)
	}
	for _, one := range p.references {
		if one.number >= len(p.widths) {
			p.failAt(fmt.Sprintf("invalid group reference %d", one.number), one.position)
		}
	}
	p.checkLooksBehind(parts)
	return parts, p, nil
}

// checkLooksBehind refuses what Python's compiler has against a pattern.
func (p *parser) checkLooksBehind(parts []part) {
	for _, one := range parts {
		if one.behind {
			if w := p.widthOf(one.ways[0]); w.low != w.high {
				panic(mistake("look-behind requires fixed-width pattern"))
			}
		}
		for _, way := range one.ways {
			p.checkLooksBehind(way)
		}
	}
}

func (p *parser) advance() {
	if p.index >= len(p.text) {
		p.next = ""
		return
	}
	end := p.index + 1
	if p.text[p.index] == '\\' {
		if end++; end > len(p.text) {
			p.failAt("bad escape (end of pattern)", len(p.text)-1)
		}
	}
	p.next = string(p.text[p.index:end])
	p.index = end
}

func (p *parser) match(what string) bool {
	if p.next != what {
		return false
	}
	p.advance()
	return true
}

func (p *parser) get() string {
	this := p.next
	p.advance()
	return this
}

// getSome is get where the pattern may not end.
func (p *parser) getSome(without string) string {
	this := p.get()
	if this == "" {
		p.fail(without, 0)
	}
	return this
}

// getWhile takes the characters to come that are among some, at most limit.
func (p *parser) getWhile(limit int, some string) string {
	var taken strings.Builder
	for range limit {
		if p.next == "" || !strings.Contains(some, p.next) {
			break
		}
		taken.WriteString(p.get())
	}
	return taken.String()
}

// getUntil takes what comes before end, which is not to be nothing, and end.
func (p *parser) getUntil(end, what string) string {
	var taken strings.Builder
	for p.next != "" && p.next != end {
		taken.WriteString(p.get())
	}
	closed := p.match(end)
	switch {
	case taken.Len() == 0 && closed:
		p.fail("missing "+what, 1)
	case taken.Len() == 0:
		p.fail("missing "+what, 0)
	case !closed:
		p.fail(fmt.Sprintf("missing %s, unterminated name", end), length(taken.String()))
	}
	return taken.String()
}

func length(text string) int { return len([]rune(text)) }

// position is where the character to come is.
func (p *parser) position() int { return p.index - length(p.next) }

// fail refuses the pattern for what is back characters before the one to come.
func (p *parser) fail(why string, back int) { p.failAt(why, p.position()-back) }

func (p *parser) failAt(why string, position int) {
	why = fmt.Sprintf("%s at position %d", why, position)
	if slices.Contains(p.text, '\n') {
		line, column := 1, position+1
		for i, one := range p.text[:position] {
			if one == '\n' {
				line, column = line+1, position-i
			}
		}
		why = fmt.Sprintf("%s (line %d, column %d)", why, line, column)
	}
	panic(mistake(why))
}

// ways reads alternatives. What all of them begin with is taken out of them, and
// those that are one character each are one set.
func (p *parser) ways(verbose bool, nested int) []part {
	var all [][]part
	for {
		all = append(all, p.sequence(verbose, nested+1, nested == 0 && len(all) == 0))
		if !p.match("|") {
			break
		}
		if nested == 0 {
			verbose = p.flags&flagVerbose != 0
		}
	}
	if len(all) == 1 {
		return all[0]
	}
	var parts []part
	for beginSame(all) {
		parts = append(parts, all[0][0])
		for i := range all {
			all[i] = all[i][1:]
		}
	}
	if set := oneSet(all); set != nil {
		return append(parts, part{op: opIn, set: set})
	}
	return append(parts, part{op: opBranch, ways: all})
}

func beginSame(ways [][]part) bool {
	for _, way := range ways {
		if len(way) == 0 || !same(way[0], ways[0][0]) {
			return false
		}
	}
	return true
}

func oneSet(ways [][]part) []part {
	var set []part
	for _, way := range ways {
		switch {
		case len(way) == 1 && way[0].op == opLiteral:
			set = append(set, way[0])
		case len(way) == 1 && way[0].op == opIn && way[0].set[0].op != opNegate:
			set = append(set, way[0].set...)
		default:
			return nil
		}
	}
	return unique(set)
}

func unique(set []part) []part {
	var kept []part
	for _, one := range set {
		if !slices.ContainsFunc(kept, func(other part) bool { return same(one, other) }) {
			kept = append(kept, one)
		}
	}
	return kept
}

// sequence reads parts, one after the other. first is whether it is the first of the
// pattern, where the flags for all of it may be.
func (p *parser) sequence(verbose bool, nested int, first bool) []part {
	parts := []part{}
	for p.next != "" && p.next != "|" && p.next != ")" {
		this := p.get()
		switch {
		case verbose && strings.Contains(" \t\n\r\v\f", this):
		case verbose && this == "#":
			for p.next != "" && p.get() != "\n" {
			}
		case this[0] == '\\':
			parts = append(parts, p.escape(this))
		case this == "[":
			parts = append(parts, p.set())
		case strings.Contains("*+?{", this):
			parts = p.repeat(this, parts)
		case this == ".":
			parts = append(parts, part{op: opAny})
		case this == "(":
			if one, is := p.group(&verbose, nested, first && len(parts) == 0); is {
				parts = append(parts, one)
			}
		case this == "^" || this == "$":
			parts = append(parts, part{op: opAt, at: this})
		default:
			parts = append(parts, literal([]rune(this)[0]))
		}
	}
	flat := make([]part, 0, len(parts))
	for _, one := range parts {
		if one.keepsTogether() {
			flat = append(flat, one.ways[0]...)
		} else {
			flat = append(flat, one)
		}
	}
	return flat
}

// set reads a set of characters, behind its bracket.
func (p *parser) set() part {
	begin := p.position() - 1
	get := func() string {
		if p.next == "" {
			p.failAt("unterminated character set", begin)
		}
		return p.get()
	}
	read := func(one string) part {
		if one[0] == '\\' {
			return p.escapeInSet(one)
		}
		return literal([]rune(one)[0])
	}
	negate := p.match("^")
	var set []part
	for {
		this := get()
		if this == "]" && len(set) > 0 {
			break
		}
		low := read(this)
		if !p.match("-") {
			set = append(set, low)
			continue
		}
		that := get()
		if that == "]" {
			set = append(set, low, literal('-'))
			break
		}
		high := read(that)
		if low.op != opLiteral || high.op != opLiteral || high.first < low.first {
			p.fail(fmt.Sprintf("bad character range %s-%s", this, that), length(this)+1+length(that))
		}
		set = append(set, part{op: opRange, first: low.first, last: high.first})
	}
	set = unique(set)
	switch {
	case len(set) == 1 && set[0].op == opLiteral && negate:
		return part{op: opNotLiteral, first: set[0].first, last: set[0].first}
	case len(set) == 1 && set[0].op == opLiteral:
		return set[0]
	case negate:
		set = slices.Insert(set, 0, part{op: opNegate})
	}
	return part{op: opIn, set: set}
}

// repeat reads how often the last of parts is repeated.
func (p *parser) repeat(this string, parts []part) []part {
	begin := p.position()
	least, most := 0, maxRepeat
	switch this {
	case "?":
		most = 1
	case "+":
		least = 1
	case "{":
		var is bool
		if least, most, is = p.times(begin); !is { // a brace, and no repeat
			p.index = begin
			p.advance()
			return append(parts, literal('{'))
		}
	}
	if len(parts) == 0 || parts[len(parts)-1].op == opAt {
		p.failAt("nothing to repeat", begin-1)
	}
	last := &parts[len(parts)-1]
	if last.op == opRepeat {
		p.failAt("multiple repeat", begin-1)
	}
	what := []part{*last}
	if last.keepsTogether() {
		what = last.ways[0]
	}
	*last = part{op: opRepeat, least: least, most: most, ways: [][]part{what}}
	if !p.match("?") {
		last.possessive = p.match("+")
	}
	return parts
}

// times reads the counts of a repeat and its closing brace.
func (p *parser) times(begin int) (least, most int, is bool) {
	if p.next == "}" {
		return 0, 0, false
	}
	low := p.getWhile(len(p.text), digits)
	high := low
	if p.match(",") {
		high = p.getWhile(len(p.text), digits)
	}
	if !p.match("}") {
		return 0, 0, false
	}
	count := func(text string, without int) int {
		if text == "" {
			return without
		}
		number, err := strconv.ParseUint(text, 10, 32)
		if err != nil || number == maxRepeat {
			panic(mistake("the repetition number is too large"))
		}
		return int(number)
	}
	least, most = count(low, 0), count(high, maxRepeat)
	if most < least {
		p.failAt("min repeat greater than max repeat", begin)
	}
	return least, most, true
}

func isLetter(character byte) bool {
	return character|0x20 >= 'a' && character|0x20 <= 'z'
}

const (
	digits      = "0123456789"
	octalDigits = "01234567"
	hexDigits   = "0123456789abcdefABCDEF"
	categories  = "dDsSwW"
)

var escapes = map[string]rune{
	"a": '\a', "b": '\b', "f": '\f', "n": '\n', "r": '\r', "t": '\t', "v": '\v', `\`: '\\',
}

// escapeInSet reads an escape in a set of characters.
func (p *parser) escapeInSet(escape string) part {
	kind := escape[1:]
	if known, is := escapes[kind]; is {
		return literal(known)
	}
	if strings.Contains(categories, kind) {
		return part{op: opCategory, category: kind}
	}
	if strings.Contains(octalDigits, kind) {
		return p.octal(escape + p.getWhile(2, octalDigits))
	}
	return p.character(escape)
}

// escape reads an escape anywhere else.
func (p *parser) escape(escape string) part {
	kind := escape[1:]
	if strings.Contains("AbBZ", kind) {
		return part{op: opAt, at: escape}
	}
	if strings.Contains(categories, kind) {
		return part{op: opIn, set: []part{{op: opCategory, category: kind}}}
	}
	if known, is := escapes[kind]; is {
		return literal(known)
	}
	if kind == "0" {
		return p.octal(escape + p.getWhile(2, octalDigits))
	}
	if !strings.Contains(digits, kind) {
		return p.character(escape)
	}
	escape += p.getWhile(1, digits)
	if strings.Trim(escape[1:], octalDigits) == "" && len(escape) == 3 {
		if third := p.getWhile(1, octalDigits); third != "" {
			return p.octal(escape + third)
		}
	}
	number, _ := strconv.Atoi(escape[1:])
	if number >= len(p.widths) {
		p.fail(fmt.Sprintf("invalid group reference %d", number), len(escape)-1)
	}
	return p.referTo(number, len(escape))
}

func (p *parser) octal(escape string) part {
	value, _ := strconv.ParseUint(escape[1:], 8, 32)
	if value > 0o377 {
		p.fail(fmt.Sprintf("octal escape value %s outside of range 0-0o377", escape), len(escape))
	}
	return literal(rune(value))
}

// character reads an escape that stands for one character, wherever it is.
func (p *parser) character(escape string) part {
	kind := escape[1:]
	if size := map[string]int{"x": 2, "u": 4, "U": 8}[kind]; size > 0 {
		escape += p.getWhile(size, hexDigits)
		if len(escape) != 2+size {
			p.fail("incomplete escape "+escape, len(escape))
		}
		if value, _ := strconv.ParseUint(escape[2:], 16, 32); value <= unicode.MaxRune {
			return literal(rune(value))
		}
		p.fail("bad escape "+escape, len(escape))
	}
	if kind == "N" {
		if !p.match("{") {
			p.fail("missing {", 0)
		}
		name := p.getUntil("}", "character name")
		// The engine knows none of the names.
		p.fail(fmt.Sprintf("undefined character name %s", screen.PyStrRepr(name)), length(name)+len(`\N{}`))
	}
	if isLetter(kind[0]) || strings.Contains(digits, kind) {
		p.fail("bad escape "+escape, len(escape))
	}
	return literal([]rune(kind)[0])
}
