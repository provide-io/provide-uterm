//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The patterns that callers give: to choose events by, or to wait for on a screen.
 *
 * Port of `provide.uterm.server._patterns`. A search cannot be stopped, and the
 * event loop does nothing else until it is over. So a pattern is taken only if
 * it cannot take long, whatever it is searched for in.
 */

import { parsePattern } from "./parser.ts";
import type { Parsed } from "./parts.ts";
import { toRegExp } from "./source.ts";
import { CostlyPatternError, checkSteps } from "./steps.ts";

/** The longest text that a pattern is searched for in, in characters. */
export const MAX_SEARCHED_CHARS = 8192;

/** A pattern that nobody searches for, and why. */
export class PatternError extends Error {
  /** Whether it is in order, but may take too long. */
  readonly isCostly: boolean;

  constructor(message: string, options: { isCostly?: boolean; cause?: unknown } = {}) {
    super(message, { cause: options.cause });
    this.isCostly = options.isCostly ?? false;
  }
}

/** A pattern that cannot take long. */
export class BoundedPattern {
  readonly #expression: RegExp;

  constructor(expression: RegExp) {
    this.#expression = expression;
  }

  /**
   * Where it first ends at or after `from`, or nothing when it is not there. What
   * is before that is not searched, but it is there: a `^` does not match just
   * because the search begins somewhere.
   */
  findEnd(text: string, from = 0): number | undefined {
    this.#expression.lastIndex = from;
    return this.#expression.test(text) ? this.#expression.lastIndex : undefined;
  }

  isIn(text: string): boolean {
    return this.findEnd(text) !== undefined;
  }

  /** Whether it is found in the first part of `screen`. */
  isAtTheBeginningOf(screen: string): boolean {
    let end = 0;
    for (let characters = 0; characters < MAX_SEARCHED_CHARS && end < screen.length; characters += 1) {
      end += (screen.codePointAt(end) as number) > 0xffff ? 2 : 1;
    }
    return this.isIn(screen.slice(0, end));
  }

  /** Whether it is found in the last part of `screen`, where a prompt is. */
  isAtTheEndOf(screen: string): boolean {
    let from = screen.length;
    for (let characters = 0; characters < MAX_SEARCHED_CHARS && from > 0; characters += 1) {
      from -= (screen.codePointAt(from - 2) ?? 0) > 0xffff ? 2 : 1;
    }
    return this.findEnd(screen, from) !== undefined;
  }

  /**
   * Whether it is found in `output`, which may be much longer than what is
   * searched at once. The pieces overlap by half, and others have their turn
   * between them.
   */
  async isInOutput(output: string): Promise<boolean> {
    for (let begin = 0; ; begin += MAX_SEARCHED_CHARS / 2) {
      const end = begin + MAX_SEARCHED_CHARS;
      const found = this.findEnd(output.slice(0, end), begin);
      // The end of a piece is not the end of the output, though `$` finds it there.
      if (found !== undefined && (found < end || end >= output.length)) {
        return true;
      }
      if (end >= output.length) {
        return false;
      }
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  }
}

function compiled(pattern: Parsed): RegExp {
  const expression = toRegExp(pattern);
  // Some are too large for the engine, which says so when it first searches.
  expression.test("");
  return expression;
}

/**
 * Compile a pattern that cannot take long.
 *
 * @param flags What `re` would be told besides: see `parts.ts`.
 * @throws {PatternError} For any other, with what is wrong. The cause of one that
 *   is none is what CPython says about it.
 */
export function compileBounded(pattern: string, maxLength: number, flags = 0): BoundedPattern {
  if (Array.from(pattern).length > maxLength) {
    throw new PatternError(`longer than ${maxLength} characters`);
  }
  let parsed: Parsed;
  let expression: RegExp;
  try {
    parsed = parsePattern(pattern, flags);
    checkSteps(parsed);
    expression = compiled(parsed);
  } catch (cause) {
    if (cause instanceof CostlyPatternError) {
      throw new PatternError(cause.message, { isCostly: true, cause });
    }
    throw new PatternError("not a valid regex", { cause });
  }
  return new BoundedPattern(expression);
}
