//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reads a pattern as CPython 3.14 does, and refuses what it refuses.
 *
 * Port of `re._parser`, with the one thing that `re._compiler` refuses. Callers
 * write their patterns for that dialect, and how long a search may take is
 * counted by what its parser makes of them: what all alternatives begin with
 * stands before them, and alternatives of one character each are a set.
 */

import { pyRepr } from "../pycompat/index.ts";
import type { Category, Member, Part, Place, Width } from "./parts.ts";
import { ASCII, DOTALL, IGNORECASE, isSingle, MULTILINE, type Parsed, TYPE_FLAGS, UNICODE, VERBOSE } from "./parts.ts";

/** A pattern that is none, and what CPython says about it. */
export class PatternSyntaxError extends Error {}

/** How often a part is repeated that has no limit, and the first count that is too large. */
const MAX_REPEAT = 4_294_967_295;
const MAX_WIDTH = 2 ** 64;

type Characters = ReadonlySet<string | undefined>;
const DIGITS: Characters = new Set("0123456789");
const OCTAL_DIGITS: Characters = new Set("01234567");
const HEX_DIGITS: Characters = new Set("0123456789abcdefABCDEF");
const WHITE_SPACE = " \t\n\r\v\f";

const ESCAPES: Readonly<Record<string, number>> = { a: 7, b: 8, f: 12, n: 10, r: 13, t: 9, v: 11, "\\": 92 };
const PLACES: Readonly<Record<string, Place>> = {
  A: "beginning_string",
  b: "boundary",
  B: "non_boundary",
  z: "end_string",
  Z: "end_string",
};
const CATEGORIES: Readonly<Record<string, Category>> = { d: "digit", s: "space", w: "word" };
const FLAGS: Readonly<Record<string, number>> = {
  i: IGNORECASE,
  m: MULTILINE,
  s: DOTALL,
  x: VERBOSE,
  a: ASCII,
  u: UNICODE,
};

const IDENTIFIER = /^[\p{ID_Start}_]\p{ID_Continue}*$/u;
const isLetter = (character: string): boolean => /[a-z]/i.test(character);

/** The pattern as the parser takes it: one character at a time, or a backslash and one. */
class Tokens {
  readonly #characters: readonly string[];
  #index = 0;
  next: string | undefined;

  constructor(pattern: string) {
    this.#characters = Array.from(pattern);
    this.#advance();
  }

  /** Where the next one begins. */
  get at(): number {
    return this.#index - Array.from(this.next ?? "").length;
  }

  seek(index: number): void {
    this.#index = index;
    this.#advance();
  }

  #advance(): void {
    let token = this.#characters[this.#index];
    if (token === "\\") {
      this.#index += 1;
      const escaped = this.#characters[this.#index];
      if (escaped === undefined) {
        throw this.#errorAt("bad escape (end of pattern)", this.#characters.length - 1);
      }
      token += escaped;
    }
    this.next = token;
    if (token !== undefined) {
      this.#index += 1;
    }
  }

  get(): string | undefined {
    const token = this.next;
    this.#advance();
    return token;
  }

  match(token: string): boolean {
    if (this.next !== token) {
      return false;
    }
    this.#advance();
    return true;
  }

  getWhile(most: number, characters: Characters): string {
    let found = "";
    while (found.length < most && characters.has(this.next)) {
      found += this.get();
    }
    return found;
  }

  getUntil(end: string, name: string): string {
    let found = "";
    for (;;) {
      const token = this.get();
      if (token === undefined) {
        throw found === ""
          ? this.error(`missing ${name}`)
          : this.error(`missing ${end}, unterminated name`, Array.from(found).length);
      }
      if (token === end) {
        if (found === "") {
          throw this.error(`missing ${name}`, 1);
        }
        return found;
      }
      found += token;
    }
  }

  /** What is wrong, `back` characters before the next one. */
  error(message: string, back = 0): PatternSyntaxError {
    return this.#errorAt(message, this.at - back);
  }

  #errorAt(message: string, position: number): PatternSyntaxError {
    const lines = this.#characters.slice(0, position).join("").split("\n");
    const inLine = this.#characters.includes("\n")
      ? ` (line ${lines.length}, column ${Array.from(lines.at(-1) as string).length + 1})`
      : "";
    return new PatternSyntaxError(`${message} at position ${position}${inLine}`);
  }
}

/** The least and the most characters that parts match, one after the other. */
function widthOf(parts: readonly Part[], widths: readonly (Width | undefined)[]): Width {
  let [least, most] = [0, 0];
  const either = (ways: readonly Width[]): Width => [
    Math.min(...ways.map(([one]) => one)),
    Math.max(...ways.map(([, one]) => one)),
  ];
  for (const part of parts) {
    const [low, high] = ((): Width => {
      switch (part.op) {
        case "branch":
          return either(part.ways.map((way) => widthOf(way, widths)));
        case "atomic":
        case "subpattern":
          return widthOf(part.parts, widths);
        case "repeat": {
          const [one, another] = widthOf(part.parts, widths);
          return [one * part.least, another === 0 ? 0 : another * part.most];
        }
        case "groupref":
          return widths[part.group] as Width;
        case "conditional":
          return either([widthOf(part.yes, widths), widthOf(part.no, widths)]);
        default:
          return isSingle(part) ? [1, 1] : [0, 0];
      }
    })();
    least += low;
    most += high;
  }
  return [Math.min(least, MAX_WIDTH), Math.min(most, MAX_WIDTH)];
}

/** Two of these are the same if this is, and what is made of other parts is like nothing else. */
function sameAs(part: Part): string | undefined {
  return isSingle(part) || part.op === "at" || part.op === "groupref" || part.op === "failure"
    ? JSON.stringify(part)
    : undefined;
}

function withoutRepeats(members: readonly Member[]): Member[] {
  return [...new Map(members.map((member) => [JSON.stringify(member), member])).values()];
}

class Parser {
  readonly #source: Tokens;
  readonly widths: (Width | undefined)[] = [undefined];
  readonly #names = new Map<string, number>();
  /** Where a condition first asked for a group that may come later. */
  readonly #asked = new Map<number, number>();
  /** How many groups there were where the outermost lookbehind began. */
  #behindFrom: number | undefined;
  flags: number;

  constructor(pattern: string, flags: number) {
    this.#source = new Tokens(pattern);
    this.flags = flags;
  }

  all(): Part[] {
    const parts = this.#alternatives((this.flags & VERBOSE) !== 0, true);
    if (this.#source.next !== undefined) {
      throw this.#source.error("unbalanced parenthesis");
    }
    for (const [group, position] of this.#asked) {
      if (group >= this.widths.length) {
        this.#source.seek(position);
        throw this.#source.error(`invalid group reference ${group}`);
      }
    }
    if ((this.flags & ASCII) === 0) {
      this.flags |= UNICODE;
    } else if ((this.flags & UNICODE) !== 0) {
      throw new PatternSyntaxError("ASCII and UNICODE flags are incompatible");
    }
    return parts;
  }

  #alternatives(verbose: boolean, isWhole = false): Part[] {
    const ways: Part[][] = [];
    let skips = verbose;
    do {
      ways.push(this.#row(skips, isWhole && ways.length === 0));
      if (isWhole) {
        skips = (this.flags & VERBOSE) !== 0;
      }
    } while (this.#source.match("|"));
    if (ways.length === 1) {
      return ways[0] as Part[];
    }
    const parts: Part[] = [];
    for (;;) {
      const [first] = ways[0] as Part[];
      const same = first && sameAs(first);
      if (same === undefined || !ways.every(([one]) => one && sameAs(one) === same)) {
        break;
      }
      const [shared] = ways.map((way) => way.shift());
      parts.push(shared as Part);
    }
    const members = ways.map(([one, ...more]): Member[] | undefined => {
      if (one === undefined || more.length > 0) {
        return undefined;
      }
      if (one.op === "literal") {
        return [{ op: "literal", code: one.code }];
      }
      return one.op === "in" && !one.not ? one.members : undefined;
    });
    parts.push(
      members.every((some) => some !== undefined)
        ? { op: "in", not: false, members: withoutRepeats(members.flat()) }
        : { op: "branch", ways },
    );
    return parts;
  }

  /** Read what stands one after the other. */
  #row(verbose: boolean, isFirst = false): Part[] {
    const source = this.#source;
    const parts: Part[] = [];
    let skips = verbose;
    for (;;) {
      const token = source.next;
      if (token === undefined || token === "|" || token === ")") {
        // A group that is none, and changes nothing, is what is in it.
        return parts.flatMap((part) => (isPlainGroup(part) ? part.parts : [part]));
      }
      source.get();
      if (skips && WHITE_SPACE.includes(token)) {
        continue;
      }
      if (skips && token === "#") {
        for (let skipped = source.get(); skipped !== undefined && skipped !== "\n"; ) {
          skipped = source.get();
        }
        continue;
      }
      if (token.startsWith("\\")) {
        parts.push(this.#escape(token.slice(1)));
      } else if (token === "[") {
        parts.push(this.#set());
      } else if ("*+?{".includes(token)) {
        this.#repeat(token, parts);
      } else if (token === "(") {
        const begin = source.at - 1;
        const group = this.#group(begin, skips);
        if (group === "flags") {
          if (!isFirst || parts.length > 0) {
            throw source.error("global flags not at the start of the expression", source.at - begin);
          }
          skips = (this.flags & VERBOSE) !== 0;
        } else if (group !== undefined) {
          parts.push(group);
        }
      } else {
        parts.push(plainPart(token));
      }
    }
  }

  /** The character that a hexadecimal escape of so many digits names. */
  #hexadecimal(kind: string, digits: number): number {
    const given = this.#source.getWhile(digits, HEX_DIGITS);
    const written = `\\${kind}${given}`;
    if (given.length !== digits) {
      throw this.#source.error(`incomplete escape ${written}`, written.length);
    }
    const code = Number.parseInt(given, 16);
    if (code > 0x10ffff) {
      throw this.#source.error(`bad escape ${written}`, written.length);
    }
    return code;
  }

  #octal(digits: string): number {
    const code = Number.parseInt(digits, 8);
    if (code > 0o377) {
      throw this.#source.error(`octal escape value \\${digits} outside of range 0-0o377`, digits.length + 1);
    }
    return code;
  }

  /** The character of an escape that is no digit's, wherever it stands. */
  #character(kind: string): number {
    const size = { x: 2, u: 4, U: 8 }[kind];
    if (size !== undefined) {
      return this.#hexadecimal(kind, size);
    }
    const code = ESCAPES[kind];
    if (code === undefined && isLetter(kind)) {
      // Among them \N{...}: here are no names of characters.
      throw this.#source.error(`bad escape \\${kind}`, 2);
    }
    return code ?? (kind.codePointAt(0) as number);
  }

  #escape(kind: string): Part {
    const place = PLACES[kind];
    if (place !== undefined) {
      return { op: "at", place };
    }
    const category = categoryOf(kind);
    if (category !== undefined) {
      return { op: "in", not: false, members: [category] };
    }
    if (kind === "0") {
      return { op: "literal", code: this.#octal(kind + this.#source.getWhile(2, OCTAL_DIGITS)) };
    }
    if (!DIGITS.has(kind)) {
      return { op: "literal", code: this.#character(kind) };
    }
    // Three octal digits are a character, and anything else is a group.
    let digits = kind + this.#source.getWhile(1, DIGITS);
    if (/[0-7]{2}/.test(digits)) {
      digits += this.#source.getWhile(1, OCTAL_DIGITS);
      if (digits.length === 3) {
        return { op: "literal", code: this.#octal(digits) };
      }
    }
    const group = Number(digits);
    if (group >= this.widths.length) {
      throw this.#source.error(`invalid group reference ${group}`, digits.length);
    }
    return this.#reference(group, digits.length + 1);
  }

  #reference(group: number, length: number): Part {
    if (this.widths[group] === undefined) {
      throw this.#source.error("cannot refer to an open group", length);
    }
    this.#refuseBehind(group);
    return { op: "groupref", group };
  }

  /** What is behind is read backwards, so a group in it is not known yet. */
  #refuseBehind(group: number): void {
    if (this.#behindFrom === undefined) {
      return;
    }
    if (this.widths[group] === undefined) {
      throw this.#source.error("cannot refer to an open group");
    }
    if (group >= this.#behindFrom) {
      throw this.#source.error("cannot refer to group defined in the same lookbehind subpattern");
    }
  }

  #member(token: string): Member {
    if (!token.startsWith("\\")) {
      return { op: "literal", code: token.codePointAt(0) as number };
    }
    const kind = token.slice(1);
    const category = categoryOf(kind);
    if (category !== undefined) {
      return category;
    }
    if (OCTAL_DIGITS.has(kind)) {
      return { op: "literal", code: this.#octal(kind + this.#source.getWhile(2, OCTAL_DIGITS)) };
    }
    if (DIGITS.has(kind)) {
      throw this.#source.error(`bad escape ${token}`, 2);
    }
    return { op: "literal", code: this.#character(kind) };
  }

  #set(): Part {
    const source = this.#source;
    const begin = source.at - 1;
    const next = (): string => {
      const token = source.get();
      if (token === undefined) {
        throw source.error("unterminated character set", source.at - begin);
      }
      return token;
    };
    const not = source.match("^");
    const members: Member[] = [];
    for (;;) {
      const token = next();
      if (token === "]" && members.length > 0) {
        break;
      }
      const first = this.#member(token);
      if (!source.match("-")) {
        members.push(first);
        continue;
      }
      const to = next();
      if (to === "]") {
        members.push(first, { op: "literal", code: 45 });
        break;
      }
      const last = this.#member(to);
      if (first.op !== "literal" || last.op !== "literal" || last.code < first.code) {
        const length = Array.from(token).length + 1 + Array.from(to).length;
        throw source.error(`bad character range ${token}-${to}`, length);
      }
      members.push({ op: "range", first: first.code, last: last.code });
    }
    const found = withoutRepeats(members);
    const [only, ...more] = found as [Member, ...Member[]];
    return only.op === "literal" && more.length === 0
      ? { op: not ? "not_literal" : "literal", code: only.code }
      : { op: "in", not, members: found };
  }

  /** How often the part before is repeated, or nothing for a brace that means itself. */
  #count(begin: number): readonly [number, number] | undefined {
    const source = this.#source;
    if (source.next === "}") {
      return undefined;
    }
    const low = source.getWhile(Number.POSITIVE_INFINITY, DIGITS);
    const high = source.match(",") ? source.getWhile(Number.POSITIVE_INFINITY, DIGITS) : low;
    if (!source.match("}")) {
      source.seek(begin);
      return undefined;
    }
    const least = Number(low);
    const most = high === "" ? Number.POSITIVE_INFINITY : Number(high);
    if (least >= MAX_REPEAT || (high !== "" && most >= MAX_REPEAT)) {
      throw new PatternSyntaxError("the repetition number is too large");
    }
    if (most < least) {
      throw source.error("min repeat greater than max repeat", source.at - begin);
    }
    return [least, most];
  }

  #repeat(token: string, parts: Part[]): void {
    const source = this.#source;
    const begin = source.at;
    const counts = {
      "?": [0, 1],
      "*": [0, Number.POSITIVE_INFINITY],
      "+": [1, Number.POSITIVE_INFINITY],
    } as const;
    const count = token === "{" ? this.#count(begin) : counts[token as "?"];
    if (count === undefined) {
      parts.push(plainPart(token));
      return;
    }
    const item = parts.at(-1);
    if (item === undefined || item.op === "at") {
      throw source.error("nothing to repeat", source.at - begin + 1);
    }
    if (item.op === "repeat") {
      throw source.error("multiple repeat", source.at - begin + 1);
    }
    const [least, most] = count;
    const greed = source.match("?") ? "min" : source.match("+") ? "possessive" : "max";
    parts[parts.length - 1] = {
      op: "repeat",
      greed,
      least,
      most,
      parts: isPlainGroup(item) ? item.parts : [item],
    };
  }

  /** The end of a group that began at `begin`. */
  #end(begin: number): void {
    if (!this.#source.match(")")) {
      throw this.#source.error("missing ), unterminated subpattern", this.#source.at - begin);
    }
  }

  /** What was opened by a parenthesis at `begin`: nothing for a comment. */
  #group(begin: number, verbose: boolean): Part | "flags" | undefined {
    const source = this.#source;
    if (!source.match("?")) {
      return this.#capture(begin, verbose);
    }
    const kind = source.get();
    if (kind === undefined) {
      throw source.error("unexpected end of pattern");
    }
    switch (kind) {
      case "P":
        return this.#named(begin, verbose);
      case ":":
        return this.#inside(begin, verbose);
      case ">": {
        const parts = this.#alternatives(verbose);
        this.#end(begin);
        return { op: "atomic", parts };
      }
      case "#":
        for (;;) {
          if (source.next === undefined) {
            throw source.error("missing ), unterminated comment", source.at - begin);
          }
          if (source.get() === ")") {
            return undefined;
          }
        }
      case "=":
      case "!":
        return this.#look(begin, kind, verbose);
      case "<": {
        const direction = source.get();
        if (direction === undefined) {
          throw source.error("unexpected end of pattern");
        }
        if (direction !== "=" && direction !== "!") {
          throw source.error(`unknown extension ?<${direction}`, Array.from(direction).length + 2);
        }
        return this.#lookBehind(begin, direction, verbose);
      }
      case "(":
        return this.#condition(begin, verbose);
      default:
        if (kind !== "-" && kind !== "L" && FLAGS[kind] === undefined) {
          throw source.error(`unknown extension ?${kind}`, Array.from(kind).length + 1);
        }
        return this.#flagged(begin, kind, verbose);
    }
  }

  #capture(begin: number, verbose: boolean, name?: string): Part {
    const group = this.widths.push(undefined) - 1;
    if (name !== undefined) {
      const other = this.#names.get(name);
      if (other !== undefined) {
        const what = `redefinition of group name '${name}' as group ${group}; was group ${other}`;
        throw this.#source.error(what, Array.from(name).length + 1);
      }
      this.#names.set(name, group);
    }
    const parts = this.#alternatives(verbose);
    this.#end(begin);
    this.widths[group] = widthOf(parts, this.widths);
    return { op: "subpattern", group, on: 0, off: 0, parts };
  }

  #inside(begin: number, verbose: boolean, on = 0, off = 0): Part {
    const parts = this.#alternatives((verbose || (on & VERBOSE) !== 0) && (off & VERBOSE) === 0);
    this.#end(begin);
    return { op: "subpattern", group: undefined, on, off, parts };
  }

  #name(end: string): string {
    const name = this.#source.getUntil(end, "group name");
    this.#checkName(name);
    return name;
  }

  #checkName(name: string): void {
    if (!IDENTIFIER.test(name)) {
      throw this.#source.error(`bad character in group name ${pyRepr(name)}`, Array.from(name).length + 1);
    }
  }

  #groupOf(name: string): number {
    const group = this.#names.get(name);
    if (group === undefined) {
      throw this.#source.error(`unknown group name '${name}'`, Array.from(name).length + 1);
    }
    return group;
  }

  #named(begin: number, verbose: boolean): Part {
    const source = this.#source;
    if (source.match("<")) {
      return this.#capture(begin, verbose, this.#name(">"));
    }
    if (source.match("=")) {
      const name = this.#name(")");
      return this.#reference(this.#groupOf(name), Array.from(name).length + 1);
    }
    const kind = source.get();
    throw kind === undefined
      ? source.error("unexpected end of pattern")
      : source.error(`unknown extension ?P${kind}`, Array.from(kind).length + 2);
  }

  #look(begin: number, kind: string, verbose: boolean, ahead = true): Part {
    const parts = this.#alternatives(verbose);
    this.#end(begin);
    return kind === "!" && parts.length === 0 ? { op: "failure" } : { op: "assert", ahead, not: kind === "!", parts };
  }

  #lookBehind(begin: number, kind: string, verbose: boolean): Part {
    const outer = this.#behindFrom;
    this.#behindFrom ??= this.widths.length;
    const part = this.#look(begin, kind, verbose, false);
    this.#behindFrom = outer;
    return part;
  }

  #condition(begin: number, verbose: boolean): Part {
    const source = this.#source;
    const name = source.getUntil(")", "group name");
    let group = Number(name);
    if (!/^\d+$/.test(name)) {
      this.#checkName(name);
      group = this.#groupOf(name);
    } else if (group === 0) {
      throw source.error("bad group number", name.length + 1);
    } else if (!this.#asked.has(group)) {
      this.#asked.set(group, source.at - name.length - 1);
    }
    this.#refuseBehind(group);
    const yes = this.#row(verbose);
    const no = source.match("|") ? this.#row(verbose) : [];
    if (source.next === "|") {
      throw source.error("conditional backref with more than two branches");
    }
    this.#end(begin);
    return { op: "conditional", group, yes, no };
  }

  /** Flags for all of the pattern, or a group that has its own. */
  #flagged(begin: number, first: string, verbose: boolean): Part | "flags" {
    const source = this.#source;
    let on = 0;
    let kind: string | undefined = first;
    /** Read the flag after this one, or what ends them. */
    const more = (ends: string, missing: string): string => {
      const token = source.get();
      if (token === undefined) {
        throw source.error(`missing ${missing}`);
      }
      if (!ends.includes(token) && token !== "L" && FLAGS[token] === undefined) {
        throw source.error(/^\p{L}/u.test(token) ? "unknown flag" : `missing ${missing}`, Array.from(token).length);
      }
      return token;
    };
    while (!")-:".includes(kind)) {
      if (kind === "L") {
        throw source.error("bad inline flags: cannot use 'L' flag with a str pattern");
      }
      on |= FLAGS[kind] as number;
      if ((on & TYPE_FLAGS) === TYPE_FLAGS) {
        throw source.error("bad inline flags: flags 'a', 'u' and 'L' are incompatible");
      }
      kind = more(")-:", "-, : or )");
    }
    if (kind === ")") {
      this.flags |= on;
      return "flags";
    }
    let off = 0;
    if (kind === "-") {
      for (kind = more("", "flag"); kind !== ":"; kind = more(":", ":")) {
        if (kind === "L" || ((FLAGS[kind] as number) & TYPE_FLAGS) !== 0) {
          throw source.error("bad inline flags: cannot turn off flags 'a', 'u' and 'L'");
        }
        off |= FLAGS[kind] as number;
      }
    }
    if ((on & off) !== 0) {
      throw source.error("bad inline flags: flag turned on and off", 1);
    }
    return this.#inside(begin, verbose, on, off);
  }
}

function categoryOf(kind: string): Member | undefined {
  const name = CATEGORIES[kind.toLowerCase()];
  return name && { op: "category", name, not: CATEGORIES[kind] === undefined };
}

function isPlainGroup(part: Part): part is Extract<Part, { op: "subpattern" }> {
  return part.op === "subpattern" && part.group === undefined && part.on === 0 && part.off === 0;
}

/** What a character stands for that begins nothing longer. */
function plainPart(token: string): Part {
  switch (token) {
    case ".":
      return { op: "any" };
    case "^":
      return { op: "at", place: "beginning" };
    case "$":
      return { op: "at", place: "end" };
    default:
      return { op: "literal", code: token.codePointAt(0) as number };
  }
}

/** Refuse to look behind for what is not always as long. */
function checkBehind(parts: readonly Part[], widths: readonly Width[]): void {
  for (const part of parts) {
    if (part.op === "assert" && !part.ahead) {
      const [least, most] = widthOf(part.parts, widths);
      if (least !== most) {
        throw new PatternSyntaxError("look-behind requires fixed-width pattern");
      }
    }
    for (const inside of insideOf(part)) {
      checkBehind(inside, widths);
    }
  }
}

/** The rows of parts that a part is made of. */
function insideOf(part: Part): Part[][] {
  switch (part.op) {
    case "branch":
      return part.ways;
    case "conditional":
      return [part.yes, part.no];
    case "assert":
    case "atomic":
    case "repeat":
    case "subpattern":
      return [part.parts];
    default:
      return [];
  }
}

/** @throws {PatternSyntaxError} When it is no pattern. */
export function parsePattern(pattern: string, flags = 0): Parsed {
  const parser = new Parser(pattern, flags);
  const parts = parser.all();
  const widths = parser.widths as Width[];
  checkBehind(parts, widths);
  return { parts, flags: parser.flags, widths };
}
