//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How many steps a search for a pattern may take.
 *
 * Port of the counting in `provide.uterm.server._patterns`. What is counted are
 * the steps of a search from one place on that fails as late as it can. Whatever
 * follows a part is tried again for each way in which that part can match:
 * `.*foo.*bar` takes millions of steps. There is one way only where the pattern
 * ends, because the search ends with it (`.*foo.*`), and where what follows
 * cannot match what is repeated (`[^:]*:`).
 */

import { charactersOf, EVERY, NEWLINE, NOTHING } from "./characters.ts";
import { isSingle, MULTILINE, type Parsed, type Part } from "./parts.ts";

/** A pattern that is in order, but may take too long. */
export class CostlyPatternError extends Error {}

/** How often a part matches, for the count, that is repeated without a limit. */
const UNLIMITED = 1000;

/** How many steps a search may take from one place on. It is tried from every place of the text. */
const MAX_STEPS = 12_000;

/** What it takes, in steps, to begin with a part that is tried apart from the rest. */
const BEGIN = 2;

/**
 * A search that begins at the beginning of a line only may take so many for
 * each character of the line, however long the lines are.
 */
const LINES = [10, 100, 1000];

/** The logarithm of what counts as endless: the number itself may be too big for a float. */
const MAX_LOG_WAYS = 100;

/** How often a search gets to a place of the pattern. */
interface Arrivals {
  count: number;
  /** How many of them are at the same place of the text, at most. */
  crowd: number;
  /** What the character before is one of. */
  before: bigint;
}

/** What comes after a place of the pattern. */
interface After {
  /** What the next character has to be one of. */
  first: bigint;
  /** How many parts are tried to find out. */
  tried: number;
  /** Nothing of it can fail. */
  sure: boolean;
}

type Taken = readonly [steps: number, then: Arrivals];

const BEGINNING: Arrivals = { count: 1, crowd: 1, before: EVERY };
const END: After = { first: EVERY, tried: 1, sure: true };

const arrivals = (count: number, crowd: number, before = EVERY): Arrivals => ({ count, crowd, before });

function afterAll(parts: readonly Part[], flags: number, after: After): After {
  return parts.reduceRight((then, part) => afterOne(part, flags, then), after);
}

/** What comes after a place where `part` is, and then `after`. */
function afterOne(part: Part, flags: number, after: After): After {
  if (isSingle(part)) {
    return { first: charactersOf(part, flags), tried: 1, sure: false };
  }
  switch (part.op) {
    case "at":
      return { first: after.first, tried: after.tried + 1, sure: false };
    case "subpattern":
      return afterAll(part.parts, (flags | part.on) & ~part.off, after);
    case "atomic":
      return afterAll(part.parts, flags, after);
    case "branch":
      return oneOf(part.ways.map((way) => afterAll(way, flags, after)));
    case "repeat":
      return oneOf([afterAll(part.parts, flags, after), ...(part.least > 0 ? [] : [after])]);
    default:
      return { first: EVERY, tried: after.tried + 1, sure: false };
  }
}

const oneOf = (ways: readonly After[]): After => ({
  first: ways.reduce((first, way) => first | way.first, NOTHING),
  tried: ways.reduce((tried, way) => tried + way.tried, 0),
  sure: ways.some((way) => way.sure),
});

/** Counts the steps of a pattern. */
class Count {
  readonly #widths: Parsed["widths"];
  readonly #unlimited: number;
  readonly #maxSteps: number;
  /**
   * Whether each line is searched from its beginning. If a search may go on in
   * the next lines, all of them could go through the same ones.
   */
  readonly #lines: boolean;
  #again = 0;

  /** @throws {CostlyPatternError} When there are more than `maxSteps`. */
  constructor({ parts, flags, widths }: Parsed, unlimited: number, maxSteps: number, lines = false) {
    this.#widths = widths;
    this.#unlimited = unlimited;
    this.#maxSteps = maxSteps;
    this.#lines = lines;
    this.#sequence(parts, flags, BEGINNING, END);
  }

  #refuseIf(costly: boolean): void {
    if (costly) {
      throw new CostlyPatternError("may take too long");
    }
  }

  /** The steps of the `parts`, one after the other, and how often the search gets past them. */
  #sequence(parts: readonly Part[], flags: number, arriving: Arrivals, after: After): Taken {
    const followedBy = [after];
    for (const part of parts.toReversed()) {
      followedBy.push(afterOne(part, flags, followedBy.at(-1) as After));
    }
    let steps = 0;
    let here = arriving;
    for (const part of parts) {
      if ((followedBy.pop() as After).sure) {
        here = arrivals(1, 1, here.before);
      }
      const [taken, then] = this.#part(part, flags, here, followedBy.at(-1) as After);
      steps += Math.max(taken, here.count);
      this.#refuseIf(steps > this.#maxSteps);
      here = then;
    }
    return [steps, here];
  }

  #part(part: Part, flags: number, here: Arrivals, after: After): Taken {
    const { count } = here;
    if (isSingle(part)) {
      const characters = charactersOf(part, flags);
      this.#refuseIf(this.#lines && this.#again > 0 && (characters & NEWLINE) !== NOTHING);
      return [count, { ...here, before: characters }];
    }
    switch (part.op) {
      case "repeat":
        return this.#repeat(part, flags, here, after);
      case "subpattern":
        return this.#sequence(part.parts, (flags | part.on) & ~part.off, here, after);
      case "branch":
        return this.#oneOf(part.ways, flags, here, after);
      case "conditional":
        return this.#oneOf([part.yes, part.no], flags, here, after);
      case "atomic":
        return [count * this.#againAndAgain(part.parts, flags, END)[0], arrivals(count, count)];
      case "assert":
        return [count * this.#againAndAgain(part.parts, flags, END)[0], here];
      case "groupref": {
        const width = Math.min((this.#widths[part.group] as readonly number[])[1] as number, this.#unlimited);
        this.#refuseIf(this.#lines && width > 1);
        return [count * width, arrivals(count, count)];
      }
      default:
        return [count, here];
    }
  }

  /** The steps of what is tried again and again, from one place on. */
  #againAndAgain(parts: readonly Part[], flags: number, after: After): Taken {
    this.#again += 1;
    const [steps, then] = this.#sequence(parts, flags, BEGINNING, after);
    this.#again -= 1;
    return [steps + BEGIN, then];
  }

  /** One of several ways, which is none where nothing has to be there. */
  #oneOf(ways: readonly (readonly Part[])[], flags: number, here: Arrivals, after: After): Taken {
    let [steps, count, crowd, before, seen] = [0, 0, 0, NOTHING, NOTHING];
    let toldApart = true;
    for (const way of ways) {
      const [taken, then] = this.#sequence(way, flags, here, after);
      const { first } = afterAll(way, flags, after);
      toldApart &&= (seen & first) === NOTHING;
      steps += taken;
      crowd += then.crowd;
      before |= then.before;
      seen |= first;
      count = toldApart ? Math.max(count, then.count) : count + then.count;
    }
    return [steps + here.count * after.tried, arrivals(count, Math.min(count, crowd), before)];
  }

  #repeat(part: Extract<Part, { op: "repeat" }>, flags: number, here: Arrivals, after: After): Taken {
    const { least, greed, parts } = part;
    const most = Math.max(least, Math.min(part.most, this.#unlimited));
    const isOneWay = greed === "possessive";
    const [only, ...others] = parts;
    if (only !== undefined && others.length === 0 && isSingle(only)) {
      return this.#repeatSingle(least, most, charactersOf(only, flags), isOneWay, here, after);
    }
    if (least === 0 && most === 1) {
      return this.#oneOf([parts, []], flags, here, after);
    }
    const { count } = here;
    const afterOnce = afterAll(parts, flags, after);
    const beginsAgain = {
      first: afterOnce.first | after.first,
      tried: afterOnce.tried + after.tried,
      sure: false,
    };
    const [steps, once] = this.#againAndAgain(parts, flags, beginsAgain);
    const isOnceOneWay = once.count <= 1;
    if (after.sure && (least <= 1 || isOnceOneWay)) {
      return [(count * least + most) * steps, BEGINNING];
    }
    if (isOneWay || (isOnceOneWay && (afterOnce.first & after.first) === NOTHING)) {
      return [count * most * (steps + after.tried), arrivals(count, count)];
    }
    if (isOnceOneWay) {
      const ways = count * (most - least + 1);
      return [count * most * steps, arrivals(ways, ways)];
    }
    // Each time in any of the ways, or not at all.
    const ways = count * Math.exp(Math.min(most * Math.log(once.count + 1), MAX_LOG_WAYS));
    return [ways * steps, arrivals(ways, ways)];
  }

  #repeatSingle(
    least: number,
    most: number,
    characters: bigint,
    isOneWay: boolean,
    { count, crowd: crowdBefore, before: beforeIt }: Arrivals,
    after: After,
  ): Taken {
    let crowd = crowdBefore;
    let steps = count * most;
    let ways = count * (most - least + 1);
    if ((beforeIt & characters) !== NOTHING) {
      this.#refuseIf(this.#lines && most > 1 && (characters & NEWLINE) !== NOTHING);
      crowd = count;
    } else {
      // It begins behind something that it does not match. So the stretches
      // of the text that it goes through do not overlap.
      const mostOfAll = crowd * this.#unlimited + count;
      steps = Math.min(steps, mostOfAll);
      ways = Math.min(ways, mostOfAll);
    }
    const before = least > 0 ? characters : characters | beforeIt;
    if (after.sure) {
      return [Math.min(steps, count * least + most), arrivals(1, 1, before)];
    }
    if (isOneWay || (characters & after.first) === NOTHING) {
      return [steps * after.tried, arrivals(count, crowd, before)];
    }
    return [steps, arrivals(ways, crowd, before)];
  }
}

function isQuickInLines(pattern: Parsed): boolean {
  const [first] = pattern.parts;
  const place = first?.op === "at" ? first.place : undefined;
  if (place !== "beginning" && place !== "beginning_string") {
    return false;
  }
  const lines = place === "beginning" && (pattern.flags & MULTILINE) !== 0;
  try {
    for (const length of LINES) {
      new Count(pattern, length, length * MAX_STEPS, lines);
    }
  } catch {
    return false;
  }
  return true;
}

/** @throws {CostlyPatternError} When a search for the pattern may take too long. */
export function checkSteps(pattern: Parsed): void {
  if (!isQuickInLines(pattern)) {
    new Count(pattern, UNLIMITED, MAX_STEPS);
  }
}
