//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { charactersOf } from "./characters.ts";
import { parsePattern } from "./parser.ts";
import type { Single } from "./parts.ts";

/** One bit for each ASCII character, and one for each kind of others. */
const ascii = (characters: string): bigint =>
  Array.from(characters).reduce((all, character) => all | (1n << BigInt(character.charCodeAt(0))), 0n);
const upTo = (count: number): bigint => (1n << BigInt(count)) - 1n;
const [DIGITS, LETTERS, SPACES, OTHERS, AN_I, A_K, AN_S] = [128n, 129n, 130n, 131n, 132n, 133n, 134n].map(
  (bit) => 1n << bit,
) as [bigint, bigint, bigint, bigint, bigint, bigint, bigint];
const [ALL_ASCII, EVERY] = [upTo(128), upTo(135)];
const NOT_ASCII = EVERY & ~ALL_ASCII;
const WHITE = ascii(" \t\n\r\v\f");
const SEPARATORS = ascii("\x1c\x1d\x1e\x1f");
const WORD = ascii("0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz");

const MAY: readonly (readonly [pattern: string, characters: bigint])[] = [
  ["\\d", ascii("0123456789") | DIGITS],
  ["(?a)\\d", ascii("0123456789")],
  ["\\s", WHITE | SEPARATORS | SPACES],
  ["(?a)\\s", WHITE],
  ["\\S", EVERY & ~(WHITE | SEPARATORS | SPACES)],
  ["(?a)\\S", EVERY & ~WHITE],
  ["\\w", WORD | DIGITS | LETTERS | AN_I | A_K | AN_S],
  ["(?a)\\w", WORD],
  ["(?a)\\W", EVERY & ~WORD],
  [".", EVERY & ~ascii("\n")],
  ["(?s).", EVERY],
  ["[b-d]", ascii("bcd")],
  ["[~-\x7f]", ascii("~\x7f")],
  ["[~-\x80]", ascii("~\x7f") | NOT_ASCII],
  ["[é-ü]", NOT_ASCII],
  ["\\x80", OTHERS],
  ["\\x85", SPACES],
  ["\u2003", SPACES],
  ["٣", DIGITS],
  ["²", LETTERS],
  ["é", LETTERS],
  ["❯", OTHERS],
  ["ı", AN_I],
  ["\u212a", A_K],
  ["ſ", AN_S],
  ["A", ascii("A")],
  ["(?i)A", ascii("aA")],
  ["(?i)a", ascii("aA")],
  ["(?i)\\[", ascii("[")],
  ["(?i)K", ascii("kK") | A_K],
  ["(?i)k", ascii("kK") | A_K],
  ["(?i)\u212a", ascii("kK") | A_K],
  ["(?i)İ", ascii("iI") | AN_I],
  ["(?i)s", ascii("sS") | AN_S],
  ["(?i)²", LETTERS | OTHERS],
  ["(?i)❯", LETTERS | OTHERS],
  ["[^\\s]", EVERY & ~(WHITE | SEPARATORS | SPACES)],
  ["[^\\s\\d]", EVERY & ~(WHITE | SEPARATORS | SPACES | DIGITS | ascii("0123456789"))],
  ["[^a]", EVERY & ~ascii("a")],
  ["[^a-cé]", EVERY & ~ascii("abc")],
  // What differs in case only is taken to match as well.
  ["(?i)[^a]", EVERY & ~ascii("a")],
];

describe("which characters a part may match", () => {
  it.each(MAY)("%j", (pattern, characters) => {
    const { parts, flags } = parsePattern(pattern);
    expect(parts).toHaveLength(1);
    expect(charactersOf(parts[0] as Single, flags)).toBe(characters);
  });
});
