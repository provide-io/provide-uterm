//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How much there is to try before a pattern is known not to match.
 *
 * Port of `_effort` from `provide.uterm.cloudflare.api._patterns`, which reads
 * what Python's own parser says. Here the pattern is read as ECMAScript does,
 * and put together as that parser does it: what all alternatives begin with
 * stands before them, and alternatives of one character each are a class.
 */

/** In how many ways something may be tried from one place on, and how long it is at least. */
export interface Effort {
  ways: number;
  length: number;
}

/** A part of a pattern. */
interface Part extends Effort {
  /** What it is, if two that say the same are the same. */
  text?: string;
  /** Whether it is one character out of some. */
  isClass?: boolean;
}

/** How a group begins that is there only to hold together what is in it. */
const PLAIN_GROUP = "(?:";

/** How often a part may match that is repeated without a limit: as often as a screen is long, more or less. */
const UNLIMITED = 1000;

/** The logarithm of what counts as endless. The number itself may be too big for a float. */
const MAX_LOG_WAYS = 100;

const GROUP = /\((?:\?(?:<[=!]|<[^>]*>|[=!]|[a-z-]*:))?/y;
const ATOM = /\\(?:x[\da-f]{2}|u[\da-f]{4}|c[a-z]|k<[^>]*>|\d+|.)|\[(?:\\.|[^\]\\])*\]|[^)|]/isy;
const REPEAT = /(?:(?<sign>[*+?])|\{(?<least>\d+)(?<open>,)?(?<most>\d*)\})\??/y;

/** What matches in one place only, or no character of its own. */
const NO_CLASS = /^(?:[.^$]$|\[\^|\\(?:[bBk]|\d))/;

/** Whatever stands one after the other multiplies the ways: each is tried with every way of those before it. */
function together(parts: readonly Effort[]): Effort {
  return {
    ways: parts.reduce((ways, part) => ways * part.ways, 1),
    length: parts.reduce((length, part) => length + part.length, 0),
  };
}

function repeated({ ways, length }: Effort, least: number, most: number): Part {
  return {
    ways:
      ways === 1
        ? Math.min(most - least + 1, UNLIMITED)
        : // Each time in any of the ways, or not at all.
          Math.exp(Math.min(most * Math.log(ways + 1), MAX_LOG_WAYS)),
    length: least * Math.max(length, 1),
  };
}

/** One of several, each of which is a row of parts. */
function oneOf(rows: Part[][]): Part[] {
  const [first, ...others] = rows as [Part[], ...Part[][]];
  if (others.length === 0) {
    return first;
  }
  const isShared = ({ text }: Part, index: number) =>
    text !== undefined && others.every((row) => row[index]?.text === text);
  const differs = first.findIndex((part, index) => !isShared(part, index));
  const prefix = differs === -1 ? first : first.slice(0, differs);
  const rests = rows.map((row) => row.slice(prefix.length));
  const classes = rests.flatMap(([part, ...more]) => (part?.isClass && more.length === 0 ? [part.text] : []));
  if (classes.length === rests.length) {
    return [...prefix, { ways: 1, length: 1, text: String(classes), isClass: true }];
  }
  const efforts = rests.map(together);
  return [
    ...prefix,
    {
      ways: efforts.reduce((ways, effort) => ways + effort.ways, 0),
      length: Math.max(...efforts.map(({ length }) => length)),
    },
  ];
}

/** Reads a pattern that is known to be one. */
class Reader {
  readonly #source: string;
  #at = 0;

  constructor(source: string) {
    this.#source = source;
  }

  /** Whatever stands here, if it is of this kind. */
  #take(kind: RegExp): RegExpExecArray | undefined {
    kind.lastIndex = this.#at;
    const found = kind.exec(this.#source) ?? undefined;
    this.#at += found?.[0].length ?? 0;
    return found;
  }

  /** Read up to the end of the group, or of the pattern. */
  parts(): Part[] {
    const rows: Part[][] = [[]];
    for (;;) {
      const next = this.#source[this.#at];
      if (next === undefined || next === ")") {
        return oneOf(rows);
      }
      if (next === "|") {
        this.#at += 1;
        rows.push([]);
      } else {
        (rows.at(-1) as Part[]).push(...this.#item());
      }
    }
  }

  /** Read one thing, and how often it is repeated. */
  #item(): Part[] {
    const item = this.#single();
    const often = this.#take(REPEAT)?.groups;
    if (often === undefined) {
      return item;
    }
    const { sign, least, open, most } = often;
    const inside = together(item);
    if (sign !== undefined) {
      return [repeated(inside, sign === "+" ? 1 : 0, sign === "?" ? 1 : Number.POSITIVE_INFINITY)];
    }
    return [repeated(inside, Number(least), open && !most ? Number.POSITIVE_INFINITY : Number(most || least))];
  }

  #single(): Part[] {
    const group = this.#take(GROUP);
    if (group === undefined) {
      const [text] = this.#take(ATOM) as RegExpExecArray;
      return [{ ways: 1, length: 1, text, isClass: !NO_CLASS.test(text) }];
    }
    const inside = this.parts();
    this.#at += 1;
    if (group[0] === PLAIN_GROUP) {
      return inside;
    }
    const { ways, length } = together(inside);
    return [{ ways, length: length + 1 }];
  }
}

/** Measure a pattern that ECMAScript takes. */
export function effortOf(source: string): Effort {
  return together(new Reader(source).parts());
}
