//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { PatternSyntaxError, parsePattern } from "./parser.ts";
import type { Part } from "./parts.ts";

/** What CPython 3.14 says about each. */
const REFUSED: readonly (readonly [pattern: string, message: string])[] = [
  ["a\\", "bad escape (end of pattern) at position 1"],
  ["(", "missing ), unterminated subpattern at position 0"],
  ["(a", "missing ), unterminated subpattern at position 0"],
  ["a)", "unbalanced parenthesis at position 1"],
  ["(?", "unexpected end of pattern at position 2"],
  ["(?P", "unexpected end of pattern at position 3"],
  ["(?P<", "missing group name at position 4"],
  ["(?P<>a)", "missing group name at position 4"],
  ["(?P<n", "missing >, unterminated name at position 4"],
  ["(?P<1>a)", "bad character in group name '1' at position 4"],
  ["(?P<n>a)(?P<n>b)", "redefinition of group name 'n' as group 2; was group 1 at position 12"],
  ["(?P=n)", "unknown group name 'n' at position 4"],
  ["(?P=n", "missing ), unterminated name at position 4"],
  ["(?Px)", "unknown extension ?Px at position 1"],
  ["(?<", "unexpected end of pattern at position 3"],
  ["(?<x)", "unknown extension ?<x at position 1"],
  ["(?~x)", "unknown extension ?~ at position 1"],
  ["(?#x", "missing ), unterminated comment at position 0"],
  ["(?=a", "missing ), unterminated subpattern at position 0"],
  ["(?:a", "missing ), unterminated subpattern at position 0"],
  ["(?>a", "missing ), unterminated subpattern at position 0"],
  ["[a", "unterminated character set at position 0"],
  ["[", "unterminated character set at position 0"],
  ["[]", "unterminated character set at position 0"],
  ["[b-a]", "bad character range b-a at position 1"],
  ["[\\d-a]", "bad character range \\d-a at position 1"],
  ["[a-\\d]", "bad character range a-\\d at position 1"],
  ["[\\8]", "bad escape \\8 at position 1"],
  ["[\\q]", "bad escape \\q at position 1"],
  ["\\q", "bad escape \\q at position 0"],
  ["\\x1", "incomplete escape \\x1 at position 0"],
  ["\\u12", "incomplete escape \\u12 at position 0"],
  ["\\U00110000", "bad escape \\U00110000 at position 0"],
  ["\\400", "octal escape value \\400 outside of range 0-0o377 at position 0"],
  ["[\\400]", "octal escape value \\400 outside of range 0-0o377 at position 1"],
  ["\\1", "invalid group reference 1 at position 1"],
  ["(a\\1)", "cannot refer to an open group at position 2"],
  ["(a)\\2", "invalid group reference 2 at position 4"],
  ["(?P<n>a(?P=n))", "cannot refer to an open group at position 11"],
  ["(?<=(a)\\1)", "cannot refer to group defined in the same lookbehind subpattern at position 9"],
  ["(?<=(?P<n>a)(?P=n))", "cannot refer to group defined in the same lookbehind subpattern at position 18"],
  ["(?<=a+)", "look-behind requires fixed-width pattern"],
  ["(?<!a|bc)", "look-behind requires fixed-width pattern"],
  ["(?:(?<=a*)b)", "look-behind requires fixed-width pattern"],
  ["*", "nothing to repeat at position 0"],
  ["a|*", "nothing to repeat at position 2"],
  ["^*", "nothing to repeat at position 1"],
  ["a**", "multiple repeat at position 2"],
  ["a+++", "multiple repeat at position 3"],
  ["a{2}{3}", "multiple repeat at position 4"],
  ["a{3,2}", "min repeat greater than max repeat at position 2"],
  ["a{4294967295}", "the repetition number is too large"],
  ["a{4294967296,}", "the repetition number is too large"],
  ["a{1,4294967295}", "the repetition number is too large"],
  ["(?i", "missing -, : or ) at position 3"],
  ["(?iz)", "unknown flag at position 3"],
  ["(?i1)", "missing -, : or ) at position 3"],
  ["(?-", "missing flag at position 3"],
  ["(?-)", "missing flag at position 3"],
  ["(?-i", "missing : at position 4"],
  ["(?-i)", "missing : at position 4"],
  ["(?-iz:a)", "unknown flag at position 4"],
  ["(?i-", "missing flag at position 4"],
  ["(?i-i:a)", "bad inline flags: flag turned on and off at position 5"],
  ["(?L)", "bad inline flags: cannot use 'L' flag with a str pattern at position 3"],
  ["(?iL)", "bad inline flags: cannot use 'L' flag with a str pattern at position 4"],
  ["(?au)", "bad inline flags: flags 'a', 'u' and 'L' are incompatible at position 4"],
  ["(?a)(?u)", "ASCII and UNICODE flags are incompatible"],
  ["(?-a:x)", "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 4"],
  ["a(?i)", "global flags not at the start of the expression at position 1"],
  ["(?:(?i)a)", "global flags not at the start of the expression at position 3"],
  ["(?(", "missing group name at position 3"],
  ["(?(1", "missing ), unterminated name at position 3"],
  ["(?(1)a)", "invalid group reference 1 at position 3"],
  ["(?(0)a)", "bad group number at position 3"],
  ["(?(n)a)", "unknown group name 'n' at position 3"],
  ["(?(1a)b)", "bad character in group name '1a' at position 3"],
  ["(a)(?(1)a|b|c)", "conditional backref with more than two branches at position 11"],
  ["(a)(?(1)a", "missing ), unterminated subpattern at position 3"],
  ["(?<=(a)(?(1)b))", "cannot refer to group defined in the same lookbehind subpattern at position 12"],
  ["((?<=(?(1)a))b)", "cannot refer to an open group at position 10"],
  ["a\n(", "missing ), unterminated subpattern at position 2 (line 2, column 1)"],
  ["a\n(?#", "missing ), unterminated comment at position 2 (line 2, column 1)"],
  ["(?x)a #b\n(", "missing ), unterminated subpattern at position 9 (line 2, column 1)"],
  ["\u{1f600}(", "missing ), unterminated subpattern at position 1"],
  ["a\u{1f600}\n\u{1f600})", "unbalanced parenthesis at position 4 (line 2, column 2)"],
  ["(?P\u{1f600})", "unknown extension ?P\u{1f600} at position 1"],
  ["(?<\u{1f600}", "unknown extension ?<\u{1f600} at position 1"],
  ["[\u{1f600}-a]", "bad character range \u{1f600}-a at position 1"],
  ["a[b", "unterminated character set at position 1"],
  ["(?x)|(?x)|", "global flags not at the start of the expression at position 5"],
  ["(a)(?(1)(?i)b)", "global flags not at the start of the expression at position 8"],
  ["(?i\\A)", "missing -, : or ) at position 3"],
  ["(?-S:a)", "unknown flag at position 3"],
  ["(?-L:a)", "bad inline flags: cannot turn off flags 'a', 'u' and 'L' at position 4"],
  ["\\181", "invalid group reference 18 at position 1"],
  ["\\811", "invalid group reference 81 at position 1"],
  ["a{4294967295,}", "the repetition number is too large"],
  ["(?(a1)b)", "unknown group name 'a1' at position 3"],
  ["(?(10)a)", "invalid group reference 10 at position 3"],
  ["(?(1)a)(?(1)b)", "invalid group reference 1 at position 3"],
  ["(?P<\\0>a)", "bad character in group name '\\\\0' at position 4"],
  ["(?P<'>a)", 'bad character in group name "\'" at position 4'],
  ["(?:a|(?<=b+)c|dd)", "look-behind requires fixed-width pattern"],
  ["(a)(?(1)(?<=b+)c|d)", "look-behind requires fixed-width pattern"],
  ["(a)(?(1)d|(?<=b+)c)", "look-behind requires fixed-width pattern"],
  ["(?>(?<=b+)c)", "look-behind requires fixed-width pattern"],
  ["(?=(?<=b+)c)", "look-behind requires fixed-width pattern"],
  ["((?<=b+)c)", "look-behind requires fixed-width pattern"],
  ["(?:(?<=b+)c)+", "look-behind requires fixed-width pattern"],
];

const code = (character: string): number => character.codePointAt(0) as number;
const literal = (character: string) => ({ op: "literal", code: code(character) }) as const;
const oneOf = (characters: string): Part => ({ op: "in", not: false, members: Array.from(characters, literal) });

/** What CPython 3.14 makes of each. */
const READ: readonly (readonly [pattern: string, parts: readonly Part[]])[] = [
  ["a b", [literal("a"), literal(" "), literal("b")]],
  ["\\377\\07\\012", [literal("\xff"), literal("\x07"), literal("\n")]],
  ["\\U0010ffff", [literal("\u{10ffff}")]],
  ["[#]", [literal("#")]],
  ["[^\\n]", [{ op: "not_literal", code: 10 }]],
  ["[ka-]", [oneOf("ka-")]],
  ["[a-a]", [{ op: "in", not: false, members: [{ op: "range", first: 97, last: 97 }] }]],
  ["[ab]|c", [oneOf("abc")]],
  ["[ab]|[^c]", [{ op: "branch", ways: [[oneOf("ab")], [{ op: "not_literal", code: 99 }]] }]],
  ["[^ab]|c", [{ op: "branch", ways: [[{ ...oneOf("ab"), not: true } as Part], [literal("c")]] }]],
  ["(?!)b|(?!)c", [{ op: "failure" }, oneOf("bc")]],
  ["(?<!)", [{ op: "failure" }]],
  ["(?<=)", [{ op: "assert", ahead: false, not: false, parts: [] }]],
  ["a{}", [literal("a"), literal("{"), literal("}")]],
  ["a{2", [literal("a"), literal("{"), literal("2")]],
  ["a+", [{ op: "repeat", greed: "max", least: 1, most: Number.POSITIVE_INFINITY, parts: [literal("a")] }]],
  ["a??", [{ op: "repeat", greed: "min", least: 0, most: 1, parts: [literal("a")] }]],
  ["(?x)a # to the end", [literal("a")]],
  ["a{2}+", [{ op: "repeat", greed: "possessive", least: 2, most: 2, parts: [literal("a")] }]],
];

describe("reading a pattern", () => {
  it.each(REFUSED)("refuses %j", (pattern, message) => {
    expect(() => parsePattern(pattern)).toThrow(new PatternSyntaxError(message));
  });

  it.each(READ)("makes the same of it: %j", (pattern, parts) => {
    expect(parsePattern(pattern).parts).toEqual(parts);
  });

  it("puts a group that all alternatives refer to before them", () => {
    expect(parsePattern("(a)(?:\\1b|\\1c)").parts.slice(1)).toEqual([{ op: "groupref", group: 1 }, oneOf("bc")]);
  });

  it("may be told that white space is nothing", () => {
    expect(parsePattern("a b", 64).parts).toEqual([literal("a"), literal("b")]);
  });

  it("has no names of characters", () => {
    expect(() => parsePattern("\\N{BULLET}")).toThrow(new PatternSyntaxError("bad escape \\N at position 0"));
  });

  it("puts what all alternatives begin with before them", () => {
    expect(parsePattern("\\bab|\\bac").parts).toEqual([
      { op: "at", place: "boundary" },
      { op: "literal", code: 97 },
      {
        op: "in",
        not: false,
        members: [
          { op: "literal", code: 98 },
          { op: "literal", code: 99 },
        ],
      },
    ]);
    // Two that look alike, but are made of parts, stay where they are.
    expect(parsePattern("(?:a)+b|(?:a)+c").parts).toMatchObject([{ op: "branch" }]);
  });

  it("knows how much each group matches", () => {
    const { widths } = parsePattern(
      "(a{2,3})(b|cde|)(\\1(?(1)x|yz))((?=ab))([a-z]*)(.{4294967294})((?(1)a))((?:)*)((?>a|bc)d)",
    );
    expect(widths.slice(1)).toEqual([
      [2, 3],
      [0, 3],
      [3, 5],
      [0, 0],
      [0, 2 ** 64],
      [4_294_967_294, 4_294_967_294],
      [0, 1],
      [0, 0],
      [2, 3],
    ]);
  });

  it("has a conditional that asks for nothing without its group", () => {
    const [, conditional] = parsePattern("(a)(?(1)b)").parts;
    expect(conditional).toEqual({ op: "conditional", group: 1, yes: [literal("b")], no: [] });
  });

  it("knows which flags it has", () => {
    expect(parsePattern("(?im)a").flags).toBe(2 + 8 + 32);
    expect(parsePattern("(?a)a", 16).flags).toBe(16 + 256);
  });
});
