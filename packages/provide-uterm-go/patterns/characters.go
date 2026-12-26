//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import (
	"strings"
	"unicode"
)

// characters is a set of them, with one bit for each ASCII character, and one for each
// kind of others: digits, the rest of \w, white space, and what is left. Three more are
// for the letters that are an i, a k and an s without regard to case.
type characters [3]uint64

const (
	kindDigits = 128 + iota
	kindLetters
	kindSpaces
	kindOthers
	kindLikeI
	kindLikeK
	kindLikeS
	kinds
)

// bits are the characters of text, and the kinds.
func bits(text string, more ...int) characters {
	var set characters
	for _, one := range []byte(text) {
		set[one/64] |= 1 << (one % 64)
	}
	for _, one := range more {
		set[one/64] |= 1 << (one % 64)
	}
	return set
}

func (set characters) or(other characters) characters {
	return characters{set[0] | other[0], set[1] | other[1], set[2] | other[2]}
}

func (set characters) and(other characters) characters {
	return characters{set[0] & other[0], set[1] & other[1], set[2] & other[2]}
}

// not is every character that is not in set.
func (set characters) not() characters {
	return characters{every[0] &^ set[0], every[1] &^ set[1], every[2] &^ set[2]}
}

func (set characters) meets(other characters) bool { return set.and(other) != characters{} }

const letters = "abcdefghijklmnopqrstuvwxyz"

var (
	every   = characters{^uint64(0), ^uint64(0), 1<<(kinds-128) - 1}
	ascii   = characters{^uint64(0), ^uint64(0), 0}
	newline = bits("\n")
	// rareSpaces are no white space to a pattern for ASCII.
	rareSpaces = bits("\x1c\x1d\x1e\x1f")
	inCategory = map[string]characters{
		"d": bits(digits, kindDigits),
		"w": bits(digits+"_"+letters+strings.ToUpper(letters), kindDigits, kindLetters, kindLikeI, kindLikeK, kindLikeS),
		"s": bits(" \t\n\r\v\f", kindSpaces).or(rareSpaces),
	}
	wordsAndOthers = bits("", kindLetters, kindOthers)
)

// sameLetters are the letters beyond ASCII that are one of two without regard to case.
var sameLetters = []struct {
	both, alike string
	kind        int
}{{"iI", "\u0130\u0131", kindLikeI}, {"kK", "\u212a", kindLikeK}, {"sS", "\u017f", kindLikeS}}

// matched is all that a part for one character may match, and maybe some more.
func matched(one part, with flags) characters {
	set, negate := one.set, one.op == opNotLiteral
	switch one.op {
	case opAny:
		if with&flagDotAll != 0 {
			return every
		}
		return newline.not()
	case opLiteral, opNotLiteral:
		set = []part{literal(one.first)}
	}
	var may, surely characters
	for _, item := range set {
		switch item.op {
		case opNegate:
			negate = true
		case opCategory:
			known := category(item.category, with)
			may, surely = may.or(known), surely.or(known)
		default:
			exactly, beyond := between(item.first, item.last)
			surely = surely.or(exactly)
			all := exactly.or(beyond)
			if with&flagIgnoreCase != 0 {
				all = inAnyCase(all)
			}
			may = may.or(all)
		}
	}
	if negate {
		return surely.not()
	}
	return may
}

func category(name string, with flags) characters {
	set := inCategory[strings.ToLower(name)]
	if with&flagASCII != 0 {
		set = set.and(ascii).and(rareSpaces.not())
	}
	if name != strings.ToLower(name) {
		return set.not()
	}
	return set
}

// between is the ASCII characters of a range, and which kinds of others it may have.
func between(first, last rune) (exactly, beyond characters) {
	for one := first; one <= min(last, unicode.MaxASCII); one++ {
		exactly = exactly.or(bits(string(one)))
	}
	switch {
	case last <= unicode.MaxASCII:
		return exactly, characters{}
	case first < last:
		return exactly, ascii.not()
	}
	kind := kindOthers
	switch {
	case unicode.Is(unicode.Nd, first):
		kind = kindDigits
	case unicode.IsLetter(first) || unicode.IsNumber(first):
		kind = kindLetters
	case unicode.IsSpace(first):
		kind = kindSpaces
	}
	for _, one := range sameLetters {
		if strings.ContainsRune(one.alike, first) {
			kind = one.kind
		}
	}
	return characters{}, bits("", kind)
}

func inAnyCase(set characters) characters {
	for i, lower := range []byte(letters) {
		if both := bits(letters[i:i+1] + string(lower-'a'+'A')); set.meets(both) {
			set = set.or(both)
		}
	}
	for _, one := range sameLetters {
		if all := bits(one.both, one.kind); set.meets(all) {
			set = set.or(all)
		}
	}
	// One letter, the iota, is also a mark below others, which is no letter.
	if set.meets(wordsAndOthers) {
		set = set.or(wordsAndOthers)
	}
	return set
}
