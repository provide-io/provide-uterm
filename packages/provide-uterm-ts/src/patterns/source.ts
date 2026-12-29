//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Writes a pattern down again for the engine that is here.
 *
 * It takes most of what CPython's does, but reads some of it in another way: a
 * `$` or a dot, letters that are not ASCII, `\A`. How long a search may take was
 * counted by what CPython makes of it, so each part has to match the same here.
 *
 * Two things stay as they are here: a reference to a group that has not matched
 * matches nothing at all instead of failing, and a condition is refused.
 */

import { PatternSyntaxError } from "./parser.ts";
import {
  ASCII,
  type Category,
  DOTALL,
  IGNORECASE,
  isSingle,
  type Member,
  MULTILINE,
  type Parsed,
  type Part,
  type Single,
  TYPE_FLAGS,
} from "./parts.ts";

/** What `\d`, `\s` and `\w` are in a text, and in ASCII. */
const MEMBERS: Readonly<Record<Category, readonly [text: string, ascii: string]>> = {
  digit: ["\\p{Nd}", "0-9"],
  space: ["\\t-\\r\\x1c-\\x20\\x85\\p{Z}", "\\t-\\r\\x20"],
  word: ["\\p{L}\\p{N}_", "a-zA-Z0-9_"],
};

/** The letters that are an i to Python. This engine knows of the first two only. */
const LETTERS_I = "[iI\\u{130}\\u{131}]";

const written = (code: number): string => {
  const character = String.fromCodePoint(code);
  return /[a-z0-9]/i.test(character) ? character : `\\u{${code.toString(16)}}`;
};

const isWithoutCase = (flags: number): boolean => (flags & IGNORECASE) !== 0;

const rangeSource = (first: number, last: number): string => `${written(first)}-${written(last)}`;

/**
 * The letters that differ from those of the range in case only, of the ASCII ones. The others are left to the engine,
 * where there are others.
 */
function otherCases(first: number, last: number): string {
  const moved = (from: number, to: number, by: number): string => {
    const [begin, end] = [Math.max(first, from), Math.min(last, to)];
    return begin > end ? "" : rangeSource(begin + by, end + by);
  };
  return moved(65, 90, 32) + moved(97, 122, -32);
}

/** Those of the characters that are named one by one, or by their range. */
function namedSource(members: readonly Member[], flags: number): string {
  return members
    .map((member) => {
      if (member.op === "category") {
        return "";
      }
      const [first, last] = member.op === "range" ? [member.first, member.last] : [member.code, member.code];
      return rangeSource(first, last) + (isWithoutCase(flags) ? otherCases(first, last) : "");
    })
    .join("");
}

const categorySource = (members: readonly Member[], flags: number): string =>
  members
    .map((member) =>
      member.op === "category"
        ? `[${member.not ? "^" : ""}${MEMBERS[member.name][(flags & ASCII) === 0 ? 0 : 1]}]`
        : "",
    )
    .join("");

/**
 * A set. Letters are compared without regard to case only where they are named:
 * `\w` has all of them, and `\W` none. So these are asked for one after the
 * other, but only once for each character: what matches in two ways would be
 * tried in both of them.
 */
function setSource(members: readonly Member[], not: boolean, flags: number): string {
  const [named, categories] = [namedSource(members, flags), categorySource(members, flags)];
  if (!isWithoutCase(flags) || (flags & ASCII) !== 0 || named === "") {
    return `[${not ? "^" : ""}${named}${categories}]`;
  }
  const hasI = new RegExp(`[[${named}]&&${LETTERS_I}]`, "v").test("iI\u0130\u0131");
  if (categories === "" && !hasI) {
    return `(?i:[${not ? "^" : ""}${named}])`;
  }
  return `(?:(?${not ? "!" : "="}(?i:[${named}])|[${categories}${hasI ? LETTERS_I : ""}])[^])`;
}

function singleSource(part: Single, flags: number): string {
  switch (part.op) {
    case "any":
      return (flags & DOTALL) === 0 ? "[^\\n]" : "[^]";
    case "in":
      return setSource(part.members, part.not, flags);
    default:
      return setSource([{ op: "range", first: part.code, last: part.code }], part.op === "not_literal", flags);
  }
}

const either = (ways: readonly string[]): string => `(?:${ways.join("|")})`;

class Writer {
  /** Which group of what is written each group is. */
  readonly #groups = new Map<number, number>();
  #count = 0;

  row(parts: readonly Part[], flags: number, isBehind = false): string {
    return parts.map((part) => this.#part(part, flags, isBehind)).join("");
  }

  #part(part: Part, flags: number, isBehind: boolean): string {
    if (isSingle(part)) {
      return singleSource(part, flags);
    }
    switch (part.op) {
      case "at":
        return placeSource(part.place, flags);
      case "branch":
        return either(part.ways.map((way) => this.row(way, flags, isBehind)));
      case "subpattern":
        return this.#group(part, flags, isBehind);
      case "atomic":
        return this.#oneWay(() => this.row(part.parts, flags, isBehind), isBehind);
      case "repeat": {
        const { least, most, greed } = part;
        const count = `{${least},${Number.isFinite(most) ? most : ""}}`;
        const repeated = () => `(?:${this.row(part.parts, flags, isBehind)})${count}`;
        return greed === "possessive" ? this.#oneWay(repeated, isBehind) : repeated() + (greed === "min" ? "?" : "");
      }
      case "groupref":
        return `(?${isWithoutCase(flags) ? "i" : ""}:\\${this.#groups.get(part.group)})`;
      case "assert": {
        const inside = this.row(part.parts, flags, !part.ahead);
        return `(?${part.ahead ? "" : "<"}${part.not ? "!" : "="}${inside})`;
      }
      case "failure":
        return "(?!)";
      default:
        // There is no way to ask whether a group matched.
        throw new PatternSyntaxError("conditions are not supported");
    }
  }

  #group({ group, on, off, parts }: Extract<Part, { op: "subpattern" }>, flags: number, isBehind: boolean): string {
    if (group !== undefined) {
      this.#count += 1;
      this.#groups.set(group, this.#count);
      return `(${this.row(parts, flags, isBehind)})`;
    }
    // A group that says which characters there are does not mean both.
    const given = (on & TYPE_FLAGS) === 0 ? flags : flags & ~TYPE_FLAGS;
    return `(?:${this.row(parts, (given | on) & ~off, isBehind)})`;
  }

  /**
   * Something that gives nothing back. What is ahead is looked at once, and then
   * taken as it was found. What is behind is always as long, so it has nothing.
   */
  #oneWay(write: () => string, isBehind: boolean): string {
    if (isBehind) {
      return `(?:${write()})`;
    }
    this.#count += 1;
    const group = this.#count;
    return `(?:(?=(${write()}))\\${group})`;
  }
}

function placeSource(place: Extract<Part, { op: "at" }>["place"], flags: number): string {
  const isInLines = (flags & MULTILINE) !== 0;
  const word = `[${MEMBERS.word[(flags & ASCII) === 0 ? 0 : 1]}]`;
  switch (place) {
    case "beginning":
      return isInLines ? "(?<=^|\\n)" : "^";
    case "beginning_string":
      return "^";
    case "end":
      // Before the last newline as well.
      return isInLines ? "(?=$|\\n)" : "(?=\\n?$)";
    case "end_string":
      return "$";
    case "boundary":
      return either([`(?<=${word})(?!${word})`, `(?<!${word})(?=${word})`]);
    default:
      return either([`(?<=${word})(?=${word})`, `(?<!${word})(?!${word})`]);
  }
}

/**
 * The expression for a pattern. It is global, so that a search may begin
 * anywhere: whoever searches says where.
 *
 * @throws {SyntaxError} When the engine cannot take it.
 */
export function toRegExp({ parts, flags }: Parsed): RegExp {
  return new RegExp(new Writer().row(parts, flags), "gv");
}
