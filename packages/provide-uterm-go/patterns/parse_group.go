//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import (
	"fmt"
	"strconv"
	"strings"
	"unicode"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

const unexpectedEnd = "unexpected end of pattern"

// group reads what is behind an opening parenthesis; false if it is no part.
func (p *parser) group(verbose *bool, nested int, first bool) (part, bool) {
	begin := p.position() - 1
	one, name, captures := part{op: opGroup}, "", true
	if p.match("?") {
		captures = false
		switch char := p.getSome(unexpectedEnd); {
		case char == "P" && p.match("<"):
			name = p.getUntil(">", "group name")
			p.checkName(name)
			captures = true
		case char == "P" && p.match("="):
			name = p.getUntil(")", "group name")
			return p.referTo(p.named(name), length(name)+1), true
		case char == "P":
			char = p.getSome(unexpectedEnd)
			p.fail("unknown extension ?P"+char, length(char)+2)
		case char == ":":
		case char == "#":
			for !p.match(")") {
				if p.next == "" {
					p.failAt("missing ), unterminated comment", begin)
				}
				p.advance()
			}
			return part{}, false
		case char == "=" || char == "!" || char == "<":
			return p.look(char, *verbose, nested, begin), true
		case char == "(":
			return p.conditional(*verbose, nested, begin), true
		case char == ">":
			one.op = opAtomic
		case char == "-" || char == "L" || flagLetters[char] != 0:
			var forAll bool
			if one.add, one.remove, forAll = p.readFlags(char); forAll {
				if !first {
					p.failAt("global flags not at the start of the expression", begin)
				}
				*verbose = p.flags&flagVerbose != 0
				return part{}, false
			}
		default:
			p.fail("unknown extension ?"+char, length(char)+1)
		}
	}
	if captures {
		one.number = p.openGroup(name)
	}
	one.ways = [][]part{p.ways((*verbose || one.add&flagVerbose != 0) && one.remove&flagVerbose == 0, nested+1)}
	p.closeParenthesis(begin)
	if captures {
		w := p.widthOf(one.ways[0])
		p.widths[one.number] = &w
	}
	return one, true
}

func (p *parser) closeParenthesis(begin int) {
	if !p.match(")") {
		p.failAt("missing ), unterminated subpattern", begin)
	}
}

func (p *parser) openGroup(name string) int {
	number := len(p.widths)
	p.widths = append(p.widths, nil)
	if before, taken := p.names[name]; taken {
		p.fail(fmt.Sprintf("redefinition of group name '%s' as group %d; was group %d", name, number, before),
			length(name)+1)
	}
	if name != "" {
		p.names[name] = number
	}
	return number
}

func (p *parser) checkName(name string) {
	for i, one := range name {
		if one != '_' && !unicode.IsLetter(one) &&
			(i == 0 || !unicode.In(one, unicode.Nd, unicode.Mn, unicode.Mc, unicode.Pc)) {
			p.fail(fmt.Sprintf("bad character in group name %s", screen.PyStrRepr(name)), length(name)+1)
		}
	}
}

// named is the number of the group with a name.
func (p *parser) named(name string) int {
	p.checkName(name)
	number, known := p.names[name]
	if !known {
		p.fail(fmt.Sprintf("unknown group name '%s'", name), length(name)+1)
	}
	return number
}

// referTo is what a group matched, which the text back characters before asks for.
func (p *parser) referTo(number, back int) part {
	if p.widths[number] == nil {
		p.fail("cannot refer to an open group", back)
	}
	p.checkBehind(number)
	return part{op: opReference, number: number}
}

// checkBehind refuses to look behind for a group that is not there yet.
func (p *parser) checkBehind(number int) {
	if p.behind == 0 {
		return
	}
	if number >= len(p.widths) || p.widths[number] == nil {
		p.fail("cannot refer to an open group", 0)
	}
	if number >= p.behind {
		p.fail("cannot refer to group defined in the same lookbehind subpattern", 0)
	}
}

// look reads what has to be there, or not, ahead or behind.
func (p *parser) look(char string, verbose bool, nested, begin int) part {
	one, before := part{op: opAssert}, p.behind
	if char == "<" {
		char = p.getSome(unexpectedEnd)
		if char != "=" && char != "!" {
			p.fail("unknown extension ?<"+char, length(char)+2)
		}
		one.behind = true
		if before == 0 {
			p.behind = len(p.widths)
		}
	}
	one.ways = [][]part{p.ways(verbose, nested+1)}
	p.behind = before
	p.closeParenthesis(begin)
	if char == "!" {
		one.op = opAssertNot
		if len(one.ways[0]) == 0 {
			return part{op: opFailure}
		}
	}
	return one
}

// maxGroups is more than the number of any group.
const maxGroups = 1073741823

// conditional reads one of two ways, by whether a group has matched.
func (p *parser) conditional(verbose bool, nested, begin int) part {
	name := p.getUntil(")", "group name")
	var number int
	if strings.Trim(name, digits) != "" {
		number = p.named(name)
	} else {
		wide, err := strconv.ParseUint(name, 10, 32)
		if err != nil || wide >= maxGroups {
			p.fail("invalid group reference "+strings.TrimLeft(name, "0"), len(name)+1)
		}
		if number = int(wide); number == 0 {
			p.fail("bad group number", len(name)+1)
		}
		p.references = append(p.references, reference{number, p.position() - len(name) - 1})
	}
	p.checkBehind(number)
	one := part{op: opConditional, number: number, ways: [][]part{p.sequence(verbose, nested+1, false), nil}}
	if p.match("|") {
		one.ways[1] = p.sequence(verbose, nested+1, false)
		if p.next == "|" {
			p.fail("conditional backref with more than two branches", 0)
		}
	}
	p.closeParenthesis(begin)
	return one
}

// readFlags reads flags, for a group or for all of the pattern.
func (p *parser) readFlags(char string) (add, remove flags, forAll bool) {
	const types = flagASCII | flagUnicode
	flag := func(missing, noTypes string) flags {
		one := flagLetters[char]
		switch {
		case char == "L" || one&types != 0 && noTypes != "":
			p.fail(noTypes, 0)
		case one == 0 && unicode.IsLetter([]rune(char)[0]):
			p.fail("unknown flag", length(char))
		case one == 0:
			p.fail(missing, length(char))
		}
		return one
	}
	for char != "-" {
		if char == "L" {
			p.fail("bad inline flags: cannot use 'L' flag with a str pattern", 0)
		}
		one := flag("missing -, : or )", "")
		add |= one
		if one&types != 0 && add&types != one {
			p.fail("bad inline flags: flags 'a', 'u' and 'L' are incompatible", 0)
		}
		switch char = p.getSome("missing -, : or )"); char {
		case ")":
			p.flags |= add
			return 0, 0, true
		case ":":
			return add, 0, false
		}
	}
	char = p.getSome("missing flag")
	for missing := "missing flag"; char != ":" || remove == 0; missing = "missing :" {
		remove |= flag(missing, "bad inline flags: cannot turn off flags 'a', 'u' and 'L'")
		char = p.getSome("missing :")
	}
	if add&remove != 0 {
		p.fail("bad inline flags: flag turned on and off", 1)
	}
	return add, remove, false
}
