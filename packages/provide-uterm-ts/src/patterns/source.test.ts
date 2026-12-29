//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { parsePattern } from "./parser.ts";
import { toRegExp } from "./source.ts";

/** Where CPython 3.14 finds each, and where it does not. */
const FOUND: readonly (readonly [pattern: string, found: readonly string[], notFound: readonly string[]])[] = [
  ["a.c", ["abc"], ["a\nc"]],
  ["(?s)a.c", ["a\nc"], []],
  ["a$", ["a", "a\n"], ["a\n\n", "ab"]],
  ["(?m)a$", ["a\nb"], ["ab"]],
  ["^b", ["b"], ["a\nb"]],
  ["(?m)^b", ["a\nb"], ["ab"]],
  ["(?m)\\Ab", ["b"], ["a\nb"]],
  ["a\\Z", ["a"], ["a\n"]],
  ["a\\z", ["a"], ["a\n"]],
  ["\\w", ["\xe9", "\xb2", "_"], ["-", "\u0345"]],
  ["\\W", [" "], ["\xe9"]],
  ["(?a)\\w", ["Z", "_"], ["\xe9"]],
  ["(?a)\\W", ["\xe9"], ["a"]],
  ["\\d", ["\u0663"], ["\xb2"]],
  ["(?a)\\d", ["7"], ["\u0663"]],
  ["\\D", ["x"], ["\u0663"]],
  ["\\s", ["\x85", "\x1c", "\u2003"], ["\ufeff", "\u200b"]],
  ["(?a)\\s", ["\x0b"], ["\u2003", "\x1c"]],
  ["\\S", ["x"], ["\x1c"]],
  ["\\bb", ["a b"], ["ab", "\xe9b"]],
  ["(?a)\\bb", ["\xe9b"], ["ab"]],
  ["a\\B", ["ab"], ["a"]],
  ["(?a)a\\B", ["ab"], ["a\xe9"]],
  ["\\Bb", ["ab"], [" b"]],
  ["[^a]", ["\n"], ["a"]],
  ["[^\\w-]", ["."], ["a", "-"]],
  ["[\\W\\d]", ["4", "."], ["a"]],
  ["[a-c]", ["b"], ["d"]],
  ["[]]", ["]"], []],
  ["[&&]", ["&"], []],
  ["\\.", ["."], ["a"]],
  ["\\x41\\u00e9\\U0001f600\\101\\0", ["A\xe9\u{1f600}A\x00"], []],
  ["[\\1-\\3]", ["\x02"], []],
  ["[\\b]", ["\x08"], ["b"]],
  ["(?i)k", ["\u212a", "K"], ["j"]],
  ["(?i)s", ["\u017f"], []],
  ["(?i)i", ["I", "\u0130", "\u0131"], ["l"]],
  ["(?i)\u0130", ["i"], []],
  ["(?i)[g-j]", ["\u0131", "H"], ["k"]],
  ["(?i)[^g-j]", ["k"], ["\u0131", "H"]],
  ["(?i)[^h]", ["k"], ["H"]],
  ["(?i)[a-c]", ["B"], ["d"]],
  ["(?i)[\u03b9\\d]", ["\u0345", "5"], ["x"]],
  ["(?i)[\\W]", ["\u0345"], ["a"]],
  ["(?i)[^\\Wx]", ["a"], ["X", "."]],
  ["(?i)[i\\d]", ["\u0130", "4"], ["x"]],
  ["(?ia)k", ["K"], ["\u212a"]],
  ["(?ia)\xe9", ["\xe9"], ["\xc9"]],
  ["(?ia)[H-J]", ["i", "J"], ["K"]],
  ["(?ia)[^h-j]", ["K"], ["I"]],
  ["(?ia)[\\d_a]", ["A", "8"], ["b"]],
  ["(?i:a)b", ["Ab"], ["aB"]],
  ["(?i)a(?-i:b)", ["Ab"], ["AB"]],
  ["a(?s:.)b.", ["a\nbc"], ["a\nb\n"]],
  ["(?u:\\w)", ["\xe9"], []],
  ["(?a)-?(?u:\\w)", ["\xe9"], []],
  ["(?a:\\w)\\w", ["a\xe9"], ["\xe9\xe9"]],
  ["(?x) a b # c\n c", ["abc"], ["a b c"]],
  ["(?x) a [ ] (?-x: b)", ["a  b"], ["ab"]],
  ["(?x: a ) b", ["a b"], []],
  ["(a|b)\\1", ["aa"], ["ab"]],
  ["(?i)(a)\\1", ["aA"], []],
  ["(?P<x>.)-(?P=x)", ["a-a"], ["a-b"]],
  ["(.)(.)(.)(.)(.)(.)(.)(.)(.)(.)\\10", ["abcdefghijj"], ["abcdefghija0"]],
  ["(a)(?<=\\1)b", ["ab"], []],
  ["(?>a+)ab", [], ["aab"]],
  ["(?>a|ab)c", ["ac"], ["abc"]],
  ["(?>(a))\\1", ["aa"], ["ab"]],
  ["a++b", ["aab"], []],
  ["a*+a", [], ["aaa"]],
  ["a?+a", ["aa"], ["a"]],
  ["a{1,2}+a", ["aaa"], ["aa"]],
  ["(?<=(?>ab))c", ["abc"], ["bc"]],
  ["a{2}", ["aa"], ["a"]],
  ["^a{,2}$", ["aa"], ["aaa"]],
  ["a{,}b", ["b"], []],
  ["a{x}", ["a{x}"], []],
  ["a{}", ["a{}"], []],
  ["a{1", ["a{1"], []],
  ["{a}", ["{a}"], []],
  ["^a{2,}?$", ["aaa"], ["a"]],
  ["^(?:ab){2,3}$", ["abab"], ["ab"]],
  ["^a??b*?$", ["abb"], []],
  ["a(?=b)", ["ab"], ["ac"]],
  ["a(?!b)", ["ac"], ["ab"]],
  ["(?<=a)b", ["ab"], ["cb"]],
  ["(?<!a)b", ["cb"], ["ab"]],
  ["a(?!)", [], ["ab"]],
  ["(?<=^a)b", ["ab"], ["cab"]],
  ["(?<=(?=ab)a)b", ["ab"], []],
  ["(?<=[^\\W\\d])x", ["ax"], ["1x"]],
  ["(?i)(?<=[\\dk])x", ["\u212aX"], ["jx"]],
  ["abc|abe|x", ["abe", "x"], ["ab"]],
  ["a|[bc]|\\d", ["c", "5"], ["d"]],
  ["a|b|cd", ["cd"], ["c"]],
  ["(?:a|b|)c", ["c"], []],
  ["a(?#no)b", ["ab"], []],
  ["", [""], []],
  ["a||b", [""], []],
  ["\u{1f600}+$", ["\u{1f600}\u{1f600}"], []],
  [".$", ["\u{1f600}"], []],
  ["^.$", ["\u{1f600}"], []],
  ["(?m)^$", ["", "a\n", "\n\na"], ["a", "ab"]],
  ["(?x:a| b)", ["b"], []],
  ["(?x)a| b", ["b"], []],
  ["a| b", [" b"], ["b"]],
  ["[ab]|[^cd]", ["z", "a"], ["c"]],
  ["^a{2?}$", ["a{2}", "a{}"], ["a{?}"]],
  ["(?a)i", ["i"], ["I"]],
  ["(?ia)!", ["!"], ["S", "k"]],
  ["(?i)_", ["_"], ["i"]],
  ["(?a)(?s:\\w)", ["a"], ["\xe9"]],
];

/** How far CPython 3.14 gets in a text. */
const ENDS: readonly (readonly [pattern: string, text: string, end: number])[] = [
  ["a+", "aaa", 3],
  ["a+?", "aaa", 1],
  ["a++", "aaa", 3],
  ["a{2,}?", "aaaa", 2],
];

describe("a pattern as this engine takes it", () => {
  it.each(FOUND)("finds what CPython finds: %j", (pattern, found, notFound) => {
    const expression = toRegExp(parsePattern(pattern));
    const isFound = (text: string): boolean => {
      expression.lastIndex = 0;
      return expression.test(text);
    };
    expect(found.filter((text) => !isFound(text))).toEqual([]);
    expect(notFound.filter(isFound)).toEqual([]);
  });

  it.each(ENDS)("gets as far as CPython does: %j in %j", (pattern, text, end) => {
    const expression = toRegExp(parsePattern(pattern));
    expect(expression.test(text)).toBe(true);
    expect(expression.lastIndex).toBe(end);
  });

  it("asks in two ways only for what is named in a category's company, or is an i", () => {
    const written = (pattern: string) => toRegExp(parsePattern(pattern)).source;
    expect(written("(?i)\\w")).toBe("[[\\p{L}\\p{N}_]]");
    expect(written("(?i)[^a]")).toBe("(?i:[^a-aA-A])");
    expect(written("(?i)[h_]")).toBe("(?i:[h-hH-H\\u{5f}-\\u{5f}])");
  });

  it("finds a character only once, though it is named and in a category", () => {
    const expression = toRegExp(parsePattern("(?i)^[a\\w]*!"));
    const begin = performance.now();
    expect(expression.test("a".repeat(200))).toBe(false);
    expect(performance.now() - begin).toBeLessThan(1000);
  });

  it("cannot ask whether a group matched", () => {
    expect(() => toRegExp(parsePattern("(a)?(?(1)b)"))).toThrow("conditions are not supported");
  });
});
