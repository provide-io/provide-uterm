//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import "slices"

// flags are the ones that a pattern is read with.
type flags int

const (
	flagIgnoreCase flags = 1 << iota
	flagMultiline
	flagDotAll
	flagVerbose
	flagASCII
	flagUnicode
)

var flagLetters = map[string]flags{
	"i": flagIgnoreCase, "m": flagMultiline, "s": flagDotAll, "x": flagVerbose, "a": flagASCII, "u": flagUnicode,
}

type operation int

const (
	opLiteral operation = iota
	opNotLiteral
	opAny
	opIn
	opRange    // in a set only
	opCategory // in a set only
	opNegate   // in a set only, and its first
	opAt
	opRepeat
	opGroup
	opBranch
	opAtomic
	opAssert
	opAssertNot
	opFailure
	opReference
	opConditional
)

// part is one element of a pattern that was read.
type part struct {
	op          operation
	first, last rune   // of a range; both are the character of a literal
	category    string // d, D, s, S, w or W
	at          string // which place
	behind      bool   // an assertion looks there
	set         []part // of characters
	least, most int    // times, of a repeat; most is maxRepeat if there is no limit
	possessive  bool   // a repeat
	number      int    // the group's, 0 if it has none
	add, remove flags  // of a group
	ways        [][]part
}

// maxRepeat is a repeat without a limit, and more than any limit may be.
const maxRepeat = 4294967295

// maxWidth bounds the widths of parts.
const maxWidth = float64(1<<63) * 2

// same reports whether two parts are equal to Python, to which no two that hold others are.
func same(a, b part) bool {
	return a.ways == nil && b.ways == nil && a.op == b.op && a.first == b.first && a.last == b.last &&
		a.category == b.category && a.at == b.at && a.number == b.number && slices.EqualFunc(a.set, b.set, same)
}

// keepsTogether is a group that does nothing else.
func (one part) keepsTogether() bool {
	return one.op == opGroup && one.number == 0 && one.add == 0 && one.remove == 0
}

// single reports whether it stands for one character.
func (one part) single() bool { return one.op <= opIn }

func literal(character rune) part { return part{op: opLiteral, first: character, last: character} }

// width is how many characters a part of a pattern matches, at least and at most.
type width struct{ low, high float64 }

func (p *parser) widthOf(parts []part) width {
	var all width
	for _, one := range parts {
		w := p.widthOfOne(one)
		all = width{min(all.low+w.low, maxWidth), min(all.high+w.high, maxWidth)}
	}
	return all
}

func (p *parser) widthOfOne(one part) width {
	switch one.op {
	case opLiteral, opNotLiteral, opAny, opIn:
		return width{1, 1}
	case opReference:
		return *p.widths[one.number]
	case opGroup, opAtomic:
		return p.widthOf(one.ways[0])
	case opRepeat:
		w := p.widthOf(one.ways[0])
		return width{w.low * float64(one.least), w.high * float64(one.most)}
	case opBranch, opConditional:
		w := p.widthOf(one.ways[0])
		for _, way := range one.ways[1:] {
			other := p.widthOf(way)
			w = width{min(w.low, other.low), max(w.high, other.high)}
		}
		return w
	default:
		return width{}
	}
}
