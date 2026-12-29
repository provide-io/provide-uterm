//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * All that one part of a pattern may match, roughly.
 *
 * A set of characters is a number with one bit for each ASCII character, and one
 * for each kind of others: digits, the rest of `\w`, white space, and what is
 * left. Three more are for the letters that are an i, a k and an s without
 * regard to case.
 */

import { ASCII, type Category, DOTALL, IGNORECASE, type Member, type Single } from "./parts.ts";

export const NOTHING = 0n;
const ONLY_ASCII = (1n << 128n) - 1n;
const DIGITS = 1n << 128n;
const LETTERS = 1n << 129n;
const SPACES = 1n << 130n;
const OTHERS = 1n << 131n;
/** Each ASCII letter that is another's equal, and which those are. */
const SAME_LETTERS = [
  { ascii: "iI", others: "\u0130\u0131", bit: 1n << 132n },
  { ascii: "kK", others: "\u212a", bit: 1n << 133n },
  { ascii: "sS", others: "\u017f", bit: 1n << 134n },
];
export const EVERY = (1n << 135n) - 1n;
export const NEWLINE = 1n << 10n;

const bits = (characters: string): bigint =>
  Array.from(characters).reduce((all, character) => all | (1n << BigInt(character.charCodeAt(0))), NOTHING);

const UPPER = bits("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
/** What is white space to Python in a text, and not in ASCII. */
const SEPARATORS = bits("\x1c\x1d\x1e\x1f");
const DIGIT = bits("0123456789");
const CATEGORIES: Readonly<Record<Category, bigint>> = {
  digit: DIGIT | DIGITS,
  word:
    DIGIT |
    bits("_") |
    UPPER |
    (UPPER << 32n) |
    DIGITS |
    LETTERS |
    SAME_LETTERS.reduce((all, { bit }) => all | bit, NOTHING),
  space: bits(" \t\n\r\v\f") | SEPARATORS | SPACES,
};

function category(name: Category, not: boolean, flags: number): bigint {
  const all = CATEGORIES[name];
  const characters = (flags & ASCII) === 0 ? all : all & ONLY_ASCII & ~SEPARATORS;
  return not ? EVERY & ~characters : characters;
}

/** The ASCII characters of a range, and which kinds of others it may have. */
function range(first: number, last: number): readonly [exactly: bigint, beyond: bigint] {
  let exactly = NOTHING;
  for (let code = first; code <= Math.min(last, 127); code += 1) {
    exactly |= 1n << BigInt(code);
  }
  if (last < 128) {
    return [exactly, NOTHING];
  }
  if (first < last) {
    return [exactly, EVERY & ~ONLY_ASCII];
  }
  const character = String.fromCodePoint(first);
  const alike = SAME_LETTERS.find(({ others }) => others.includes(character));
  if (alike !== undefined) {
    return [NOTHING, alike.bit];
  }
  if (/\p{Nd}/u.test(character)) {
    return [NOTHING, DIGITS];
  }
  if (/[\p{L}\p{N}]/u.test(character)) {
    return [NOTHING, LETTERS];
  }
  return [NOTHING, /[\x85\p{Z}]/u.test(character) ? SPACES : OTHERS];
}

function inAnyCase(characters: bigint): bigint {
  let all = characters | ((characters & UPPER) << 32n) | ((characters >> 32n) & UPPER);
  for (const { ascii, bit } of SAME_LETTERS) {
    if ((all & (bits(ascii) | bit)) !== NOTHING) {
      all |= bits(ascii) | bit;
    }
  }
  // One letter, the iota, is also a mark below others, which is no letter.
  return (all & (LETTERS | OTHERS)) === NOTHING ? all : all | LETTERS | OTHERS;
}

/** All that a part may match that stands for one character, and maybe some more. */
export function charactersOf(part: Single, flags: number): bigint {
  if (part.op === "any") {
    return (flags & DOTALL) === 0 ? EVERY & ~NEWLINE : EVERY;
  }
  const isSet = part.op === "in";
  const members: readonly Member[] = isSet ? part.members : [{ op: "range", first: part.code, last: part.code }];
  let may = NOTHING;
  let surely = NOTHING;
  for (const member of members) {
    if (member.op === "category") {
      const matched = category(member.name, member.not, flags);
      may |= matched;
      surely |= matched;
      continue;
    }
    const [exactly, beyond] =
      member.op === "range" ? range(member.first, member.last) : range(member.code, member.code);
    surely |= exactly;
    may |= (flags & IGNORECASE) === 0 ? exactly | beyond : inAnyCase(exactly | beyond);
  }
  return part.op === "not_literal" || (isSet && part.not) ? EVERY & ~surely : may;
}
