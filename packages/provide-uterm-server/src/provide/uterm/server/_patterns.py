#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The patterns that callers give: to choose events by, or to wait for on a screen.

A search cannot be stopped, and the event loop does nothing else until it is
over. So a pattern is taken only if it cannot take long, whatever it is
searched for in. Like ``_net``, this module needs the standard library only.

What is counted are the steps of a search from one place on that fails as late
as it can. Whatever follows a part is tried again for each way in which that
part can match: ``.*foo.*bar`` takes millions of steps. There is one way only
where the pattern ends, because the search ends with it (``.*foo.*``), and where
what follows cannot match what is repeated (``[^:]*:``).
"""

from __future__ import annotations

import asyncio
import functools
import math
import re
from dataclasses import dataclass, replace
from typing import Any

_parser: Any = re._parser  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

# The longest text that a pattern is searched for in.
MAX_SEARCHED_CHARS = 8192
# How often a part matches, for the count, that is repeated without a limit.
_UNLIMITED = 1000
# How many steps a search may take from one place on. It is tried from every
# place of the text.
_MAX_STEPS = 12_000
# What it takes, in steps, to begin with a part that is tried apart from the rest.
_BEGIN = 2
# A search that begins at the beginning of a line only may take so many for each
# character of the line, however long the lines are.
_LINES = (10, 100, 1000)

# A set of characters is a number with one bit for each ASCII character, and one
# for each kind of others: digits, the rest of \w, white space, and what is left.
# Three more are for the letters that are an i, a k and an s without regard to case.
_ASCII = (1 << 128) - 1
_DIGITS, _LETTERS, _SPACES, _OTHERS, *_LIKE_ASCII = (1 << bit for bit in range(128, 135))
_EVERY = (1 << 135) - 1
_NEWLINE = 1 << ord("\n")
_SAME_LETTERS = tuple(zip(("iI", "kK", "sS"), ("\u0130\u0131", "\u212a", "\u017f"), _LIKE_ASCII, strict=True))


def _bits(characters: str) -> int:
    return sum(1 << ord(character) for character in characters)


_UPPER = _bits("ABCDEFGHIJKLMNOPQRSTUVWXYZ")
_CATEGORIES = {
    "DIGIT": _bits("0123456789") | _DIGITS,
    "WORD": _bits("0123456789_") | _UPPER | _UPPER << 32 | _DIGITS | _LETTERS | sum(_LIKE_ASCII),
    "SPACE": _bits(" \t\n\r\v\f\x1c\x1d\x1e\x1f") | _SPACES,
}
_SINGLE = {"LITERAL", "NOT_LITERAL", "ANY", "IN"}


class CostlyPatternError(ValueError):
    """A pattern that is in order, but may take too long."""


@dataclass(frozen=True)
class _Arrivals:
    """How often a search gets to a place of the pattern."""

    count: float = 1
    # How many of them are at the same place of the text, at most.
    crowd: float = 1
    # What the character before is one of.
    before: int = _EVERY


@dataclass(frozen=True)
class _After:
    """What comes after a place of the pattern."""

    # What the next character has to be one of, and how many parts are tried to find out.
    first: int = _EVERY
    tried: int = 1
    # Nothing of it can fail.
    sure: bool = True


@functools.lru_cache(maxsize=64)
def compile_bounded(pattern: str, max_length: int, flags: int = 0) -> re.Pattern[str]:
    """Compile a pattern that cannot take long; a ``ValueError`` says what is wrong with any other."""
    if len(pattern) > max_length:
        raise ValueError(f"longer than {max_length} characters")
    try:
        parsed = _parser.parse(pattern, flags)
        compiled = re.compile(pattern, flags)
    except (re.error, OverflowError, RecursionError) as exc:
        raise ValueError("not a valid regex") from exc
    if not _is_quick_in_lines(parsed, compiled.flags):
        _Count(parsed, compiled.flags, _UNLIMITED, _MAX_STEPS)
    return compiled


async def is_in_output(pattern: re.Pattern[str], output: str) -> bool:
    """Whether *pattern* is found in *output*, which may be much longer than what is searched at once.

    The pieces overlap by half, and the event loop goes on between them.
    """
    begin = 0
    while True:
        end = begin + MAX_SEARCHED_CHARS
        found = pattern.search(output, begin, end)
        # The end of a piece is not the end of the output, though ``$`` finds it there.
        if found and (found.end() < end or end >= len(output)):
            return True
        if end >= len(output):
            return False
        begin += MAX_SEARCHED_CHARS // 2
        await asyncio.sleep(0)


def is_at_the_end_of(pattern: re.Pattern[str], screen: str) -> bool:
    """Whether *pattern* is found in the last part of *screen*, where a prompt is."""
    return pattern.search(screen, max(0, len(screen) - MAX_SEARCHED_CHARS)) is not None


def _is_quick_in_lines(parsed: Any, flags: int) -> bool:
    begins_at = str(parsed[0][1]) if len(parsed) else ""
    if begins_at not in {"AT_BEGINNING", "AT_BEGINNING_STRING"}:
        return False
    lines = begins_at == "AT_BEGINNING" and bool(flags & re.MULTILINE)
    try:
        for length in _LINES:
            _Count(parsed, flags, length, length * _MAX_STEPS, lines=lines)
    except CostlyPatternError:
        return False
    return True


class _Count:
    """Counts the steps of a parsed pattern; ``CostlyPatternError`` if there are too many."""

    def __init__(self, parsed: Any, flags: int, unlimited: int, max_steps: int, *, lines: bool = False) -> None:
        self._group_widths = parsed.state.groupwidths
        self._unlimited = unlimited
        self._max_steps = max_steps
        # Whether each line is searched from its beginning. If a search may go
        # on in the next lines, all of them could go through the same ones.
        self._lines = lines
        self._again = 0
        self._sequence(parsed, flags, _Arrivals(), _After())

    def _refuse_if(self, costly: bool) -> None:
        if costly:
            raise CostlyPatternError("may take too long")

    def _sequence(self, parts: Any, flags: int, arrivals: _Arrivals, after: _After) -> tuple[float, _Arrivals]:
        """The steps of the *parts*, one after the other, and how often the search gets past them."""
        followed_by = [after]
        for part in reversed(list(parts)):
            followed_by.append(_and_then(part, flags, followed_by[-1]))
        steps = 0.0
        for operation, argument in parts:
            if followed_by.pop().sure:
                arrivals = _Arrivals(before=arrivals.before)
            taken, then = self._part(str(operation), argument, flags, arrivals, followed_by[-1])
            steps += max(taken, arrivals.count)
            self._refuse_if(steps > self._max_steps)
            arrivals = then
        return steps, arrivals

    def _part(
        self, operation: str, argument: Any, flags: int, arrivals: _Arrivals, after: _After
    ) -> tuple[float, _Arrivals]:
        count = arrivals.count
        if operation in _SINGLE:
            characters = _characters(operation, argument, flags)
            self._refuse_if(self._lines and self._again > 0 and bool(characters & _NEWLINE))
            return count, replace(arrivals, before=characters)
        if operation.endswith("_REPEAT"):
            return self._repeat(operation, argument, flags, arrivals, after)
        if operation == "SUBPATTERN":
            _, more, fewer, parts = argument
            return self._sequence(parts, (flags | more) & ~fewer, arrivals, after)
        if operation in {"BRANCH", "GROUPREF_EXISTS"}:
            return self._one_of(list(argument[1]) if operation == "BRANCH" else argument[1:], flags, arrivals, after)
        if operation == "ATOMIC_GROUP":
            return count * self._alone(argument, flags, _After()), _Arrivals(count, count)
        if operation in {"ASSERT", "ASSERT_NOT"}:
            return count * self._alone(argument[1], flags, _After()), arrivals
        if operation == "GROUPREF":
            width = min(self._group_widths[argument][1], self._unlimited)
            self._refuse_if(self._lines and width > 1)
            return count * width, _Arrivals(count, count)
        return count, arrivals  # a place, such as ^ and \b

    def _alone(self, parts: Any, flags: int, after: _After) -> float:
        """The steps of what is tried again and again, from one place on."""
        return self._again_and_again(parts, flags, after)[0]

    def _again_and_again(self, parts: Any, flags: int, after: _After) -> tuple[float, _Arrivals]:
        self._again += 1
        steps, then = self._sequence(parts, flags, _Arrivals(), after)
        self._again -= 1
        return steps + _BEGIN, then

    def _one_of(self, ways: list[Any], flags: int, arrivals: _Arrivals, after: _After) -> tuple[float, _Arrivals]:
        """One of several ways, which is none where nothing has to be there."""
        steps, count, crowd, before, seen = 0.0, 0.0, 0.0, 0, 0
        tell_apart = True
        for way in ways:
            taken, then = self._sequence(way or [], flags, arrivals, after)
            first = _all_of(way or [], flags, after).first
            tell_apart = tell_apart and not seen & first
            steps, crowd = steps + taken, crowd + then.crowd
            before, seen = before | then.before, seen | first
            count = max(count, then.count) if tell_apart else count + then.count
        return steps + arrivals.count * after.tried, _Arrivals(count, min(count, crowd), before)

    def _repeat(
        self, operation: str, argument: Any, flags: int, arrivals: _Arrivals, after: _After
    ) -> tuple[float, _Arrivals]:
        least, most, parts = argument
        most = max(least, min(most, self._unlimited))
        count, one_way = arrivals.count, operation == "POSSESSIVE_REPEAT"
        if len(parts) == 1 and str(parts[0][0]) in _SINGLE:
            return self._repeat_single(least, most, _characters(*_named(parts[0]), flags), one_way, arrivals, after)
        if (least, most) == (0, 1):
            return self._one_of([parts, []], flags, arrivals, after)
        after_one = _all_of(parts, flags, after)
        begins_again = _After(after_one.first | after.first, after_one.tried + after.tried, sure=False)
        steps, once = self._again_and_again(parts, flags, begins_again)
        if after.sure and (least <= 1 or once.count <= 1):
            return (count * least + most) * steps, _Arrivals()
        if one_way or (once.count <= 1 and not after_one.first & after.first):
            return count * most * (steps + after.tried), _Arrivals(count, count)
        if once.count <= 1:
            ways = count * (most - least + 1)
            return count * most * steps, _Arrivals(ways, ways)
        # Each time in any of the ways, or not at all. The logarithm is there
        # because the number itself may be too big for a float.
        ways = count * math.exp(min(most * math.log(once.count + 1), 100.0))
        return ways * steps, _Arrivals(ways, ways)

    def _repeat_single(
        self, least: int, most: int, characters: int, one_way: bool, arrivals: _Arrivals, after: _After
    ) -> tuple[float, _Arrivals]:
        count, crowd = arrivals.count, arrivals.crowd
        steps, ways = count * most, count * (most - least + 1)
        if arrivals.before & characters:
            self._refuse_if(self._lines and most > 1 and bool(characters & _NEWLINE))
            crowd = count
        else:
            # It begins behind something that it does not match. So the
            # stretches of the text that it goes through do not overlap.
            most_of_all = crowd * self._unlimited + count
            steps, ways = min(steps, most_of_all), min(ways, most_of_all)
        before = characters if least else characters | arrivals.before
        if after.sure:
            return min(steps, count * least + most), _Arrivals(1, 1, before)
        if one_way or not characters & after.first:
            return steps * after.tried, _Arrivals(count, crowd, before)
        return steps, _Arrivals(ways, crowd, before)


def _named(part: Any) -> tuple[str, Any]:
    return str(part[0]), part[1]


def _all_of(parts: Any, flags: int, after: _After) -> _After:
    for part in reversed(list(parts)):
        after = _and_then(part, flags, after)
    return after


def _and_then(part: Any, flags: int, after: _After) -> _After:
    """What comes after a place where *part* is, and then *after*."""
    operation, argument = _named(part)
    if operation in _SINGLE:
        return _After(_characters(operation, argument, flags), 1, sure=False)
    if operation == "AT":
        return _After(after.first, after.tried + 1, sure=False)
    if operation == "SUBPATTERN":
        _, more, fewer, parts = argument
        return _all_of(parts, (flags | more) & ~fewer, after)
    if operation == "ATOMIC_GROUP":
        return _all_of(argument, flags, after)
    if operation == "BRANCH":
        ways = [_all_of(parts, flags, after) for parts in argument[1]]
    elif operation.endswith("_REPEAT"):
        least, _, parts = argument
        ways = [_all_of(parts, flags, after), *([] if least else [after])]
    else:
        return _After(tried=after.tried + 1, sure=False)
    first = functools.reduce(int.__or__, (way.first for way in ways))
    return _After(first, sum(way.tried for way in ways), any(way.sure for way in ways))


def _characters(operation: str, argument: Any, flags: int) -> int:
    """All that a part may match that stands for one character, and maybe some more."""
    if operation == "ANY":
        return _EVERY if flags & re.DOTALL else _EVERY & ~_NEWLINE
    parts: list[tuple[Any, Any]] = argument
    if operation != "IN":
        parts = [("LITERAL", argument)] if operation == "LITERAL" else [("NEGATE", None), ("LITERAL", argument)]
    may = surely = 0
    for code, item in parts:
        kind = str(code)
        if kind == "CATEGORY":
            matched = _category(str(item), flags)
            may, surely = may | matched, surely | matched
        elif kind != "NEGATE":
            exactly, beyond = _range(*(item if kind == "RANGE" else (item, item)))
            surely |= exactly
            may |= _in_any_case(exactly | beyond) if flags & re.IGNORECASE else exactly | beyond
    return _EVERY & ~surely if str(parts[0][0]) == "NEGATE" else may


def _category(name: str, flags: int) -> int:
    _, _, name = name.partition("_")
    characters = _CATEGORIES[name.removeprefix("NOT_")]
    if flags & re.ASCII:
        characters &= _ASCII & ~_bits("\x1c\x1d\x1e\x1f")
    return _EVERY & ~characters if name.startswith("NOT_") else characters


def _range(first: int, last: int) -> tuple[int, int]:
    """The ASCII characters of a range, and which kinds of others it may have."""
    exactly = sum(1 << code for code in range(first, min(last, 127) + 1))
    if last < 128:
        return exactly, 0
    if first < last:
        return exactly, _EVERY & ~_ASCII
    character = chr(first)
    for _, alike, bit in _SAME_LETTERS:
        if character in alike:
            return 0, bit
    if character.isdecimal():
        return 0, _DIGITS
    if character.isalnum():
        return 0, _LETTERS
    return 0, _SPACES if character.isspace() else _OTHERS


def _in_any_case(characters: int) -> int:
    characters |= (characters & _UPPER) << 32 | characters >> 32 & _UPPER
    for letters, _, bit in _SAME_LETTERS:
        if characters & (_bits(letters) | bit):
            characters |= _bits(letters) | bit
    # One letter, the iota, is also a mark below others, which is no letter.
    return characters | _LETTERS | _OTHERS if characters & (_LETTERS | _OTHERS) else characters
