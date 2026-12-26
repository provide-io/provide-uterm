//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package patterns

import (
	"math"
	"slices"
)

// What is counted are the steps of a search from one place on that fails as late as it
// can. Whatever follows a part is tried again for each way in which that part can
// match: .*foo.*bar takes millions of steps. There is one way only where the pattern
// ends, because the search ends with it (.*foo.*), and where what follows cannot match
// what is repeated ([^:]*:). Port of server/_patterns._Count.

const (
	// unlimited is how often a part matches, for the count, that is repeated without a limit.
	unlimited = 1000
	// maxSteps is how many a search may take from one place on. It is tried from every
	// place of the text.
	maxSteps = 12_000
	// begins is what it takes, in steps, to begin with a part that is tried apart from
	// the rest.
	begins = 2
)

// arrivals is how often a search gets to a place of the pattern.
type arrivals struct {
	count float64
	crowd float64 // how many of them are at the same place of the text, at most
	// before is what the character before is one of.
	before characters
}

// after is what comes after a place of the pattern.
type after struct {
	// first is what the next character has to be one of, and tried is how many parts
	// are tried to find out.
	first characters
	tried float64
	sure  bool // nothing of it can fail
}

func once(before characters) arrivals { return arrivals{1, 1, before} }

func many(count float64) arrivals { return arrivals{count, count, every} }

func atTheEnd() after { return after{every, 1, true} }

// tooMany is what a counter panics with.
type tooMany struct{}

type counter struct {
	groups    []*width
	unlimited float64
	maxSteps  float64
	// lines is whether each line is searched from its beginning. If a search may go on
	// in the next lines, all of them could go through the same ones.
	lines bool
	again int
}

// takesLong reports whether a search for the pattern that p read may take too long.
func takesLong(parts []part, p *parser) bool {
	return !isQuickInLines(parts, p) && !(&counter{p.widths, unlimited, maxSteps, false, 0}).isQuick(parts, p.flags)
}

// isQuickInLines reports whether a search that begins at the beginning of a line only
// takes no more than so many steps for each character of it, however long it is.
func isQuickInLines(parts []part, p *parser) bool {
	if len(parts) == 0 || parts[0].at != "^" && parts[0].at != `\A` {
		return false
	}
	lines := parts[0].at == "^" && p.flags&flagMultiline != 0
	for _, length := range []float64{10, 100, 1000} {
		if !(&counter{p.widths, length, length * maxSteps, lines, 0}).isQuick(parts, p.flags) {
			return false
		}
	}
	return true
}

func (c *counter) isQuick(parts []part, with flags) (quick bool) {
	defer func() {
		if caught := recover(); caught != nil {
			_ = caught.(tooMany)
		}
	}()
	c.sequence(parts, with, once(every), atTheEnd())
	return true
}

func (c *counter) refuseIf(costly bool) {
	if costly {
		panic(tooMany{})
	}
}

// sequence answers the steps of parts, one after the other, and how often the search
// gets past them.
func (c *counter) sequence(parts []part, with flags, come arrivals, then after) (float64, arrivals) {
	followed := make([]after, len(parts)+1)
	followed[len(parts)] = then
	for i, one := range slices.Backward(parts) {
		followed[i] = andThen(one, with, followed[i+1])
	}
	steps := 0.0
	for i, one := range parts {
		if followed[i].sure {
			come = once(come.before)
		}
		taken, past := c.part(one, with, come, followed[i+1])
		steps += max(taken, come.count)
		c.refuseIf(steps > c.maxSteps)
		come = past
	}
	return steps, come
}

func (c *counter) part(one part, with flags, come arrivals, then after) (float64, arrivals) {
	switch one.op {
	case opLiteral, opNotLiteral, opAny, opIn:
		come.before = matched(one, with)
		c.refuseIf(c.lines && c.again > 0 && come.before.meets(newline))
		return come.count, come
	case opRepeat:
		return c.repeat(one, with, come, then)
	case opGroup:
		return c.sequence(one.ways[0], (with|one.add)&^one.remove, come, then)
	case opBranch, opConditional:
		return c.oneOf(one.ways, with, come, then)
	case opAtomic:
		steps, _ := c.alone(one.ways[0], with, atTheEnd())
		return come.count * steps, many(come.count)
	case opAssert, opAssertNot:
		steps, _ := c.alone(one.ways[0], with, atTheEnd())
		return come.count * steps, come
	case opReference:
		w := min(c.groups[one.number].high, c.unlimited)
		c.refuseIf(c.lines && w > 1)
		return come.count * w, many(come.count)
	default: // a place, such as ^ and \b
		return come.count, come
	}
}

// alone answers the steps of what is tried again and again, from one place on.
func (c *counter) alone(parts []part, with flags, then after) (float64, arrivals) {
	c.again++
	steps, past := c.sequence(parts, with, once(every), then)
	c.again--
	return steps + begins, past
}

// oneOf is one of several ways, which is none where nothing has to be there.
func (c *counter) oneOf(ways [][]part, with flags, come arrivals, then after) (float64, arrivals) {
	var past arrivals
	var seen characters
	steps, tellApart := come.count*then.tried, true
	for _, way := range ways {
		taken, one := c.sequence(way, with, come, then)
		first := allOf(way, with, then).first
		tellApart = tellApart && !seen.meets(first)
		steps += taken
		past.crowd += one.crowd
		past.before, seen = past.before.or(one.before), seen.or(first)
		if tellApart {
			past.count = max(past.count, one.count)
		} else {
			past.count += one.count
		}
	}
	past.crowd = min(past.count, past.crowd)
	return steps, past
}

func (c *counter) repeat(one part, with flags, come arrivals, then after) (float64, arrivals) {
	parts, least := one.ways[0], float64(one.least)
	most := max(least, min(float64(one.most), c.unlimited))
	count := come.count
	if len(parts) == 1 && parts[0].single() {
		return c.repeatSingle(least, most, matched(parts[0], with), one.possessive, come, then)
	}
	if least == 0 && most == 1 {
		return c.oneOf([][]part{parts, nil}, with, come, then)
	}
	afterOne := allOf(parts, with, then)
	steps, past := c.alone(parts, with, after{afterOne.first.or(then.first), afterOne.tried + then.tried, false})
	switch {
	case then.sure && (least <= 1 || past.count <= 1):
		return (count*least + most) * steps, once(every)
	case one.possessive || past.count <= 1 && !afterOne.first.meets(then.first):
		return count * most * (steps + then.tried), many(count)
	case past.count <= 1:
		return count * most * steps, many(count * (most - least + 1))
	}
	// Each time in any of the ways, or not at all. The logarithm is there because the
	// number itself may be too big.
	ways := count * math.Exp(min(most*math.Log(past.count+1), 100))
	return ways * steps, many(ways)
}

func (c *counter) repeatSingle(least, most float64, what characters, oneWay bool, come arrivals, then after) (float64, arrivals) {
	count := come.count
	steps, ways := count*most, count*(most-least+1)
	past := arrivals{ways, come.crowd, what}
	if come.before.meets(what) {
		c.refuseIf(c.lines && most > 1 && what.meets(newline))
		past.crowd = count
	} else {
		// It begins behind something that it does not match. So the stretches of the
		// text that it goes through do not overlap.
		mostOfAll := come.crowd*c.unlimited + count
		steps, past.count = min(steps, mostOfAll), min(ways, mostOfAll)
	}
	if least == 0 {
		past.before = what.or(come.before)
	}
	if then.sure {
		return min(steps, count*least+most), once(past.before)
	}
	if oneWay || !what.meets(then.first) {
		past.count = count
		return steps * then.tried, past
	}
	return steps, past
}

func allOf(parts []part, with flags, then after) after {
	for _, one := range slices.Backward(parts) {
		then = andThen(one, with, then)
	}
	return then
}

// andThen is what comes after a place where one is, and then what then says.
func andThen(one part, with flags, then after) after {
	var ways [][]part
	switch one.op {
	case opLiteral, opNotLiteral, opAny, opIn:
		return after{matched(one, with), 1, false}
	case opAt:
		return after{then.first, then.tried + 1, false}
	case opGroup:
		return allOf(one.ways[0], (with|one.add)&^one.remove, then)
	case opAtomic:
		return allOf(one.ways[0], with, then)
	case opBranch:
		ways = one.ways
	case opRepeat:
		if ways = one.ways; one.least == 0 {
			ways = [][]part{one.ways[0], nil}
		}
	default:
		return after{every, then.tried + 1, false}
	}
	var all after
	for _, way := range ways {
		next := allOf(way, with, then)
		all = after{all.first.or(next.first), all.tried + next.tried, all.sure || next.sure}
	}
	return all
}
