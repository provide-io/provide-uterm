//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { BoundedPattern, compileBounded, IGNORECASE, MAX_SEARCHED_CHARS, MULTILINE, PatternError } from "./index.ts";

interface Row {
  name?: string;
  pattern: string;
  flags?: string;
  error: string | null;
}

const { patterns, prompts, random } = loadGolden<{ patterns: Row[]; prompts: Row[]; random: Row[] }>(
  "pattern_safety_golden.json",
);

/** The longest pattern that chooses events. */
const MAX_LENGTH = 256;

/** What this engine cannot do: it has no way to ask whether a group matched. */
const CONDITIONS = new Set(["a condition"]);

const problemOf = ({ pattern, flags = "" }: Row): string | null => {
  try {
    compileBounded(pattern, MAX_LENGTH, flags === "im" ? IGNORECASE | MULTILINE : 0);
    return null;
  } catch (error) {
    return (error as Error).message;
  }
};

describe("a pattern that a caller gives", () => {
  it.each(patterns)("is taken or not: $name", (row) => {
    expect(problemOf(row)).toBe(CONDITIONS.has(row.name as string) ? "not a valid regex" : row.error);
  });

  it.each(prompts)("is what people wait for: $pattern ($flags)", (row) => {
    expect(problemOf(row)).toBe(row.error);
  });

  it("is judged as the reference does where nobody would look", () => {
    const differing = random.filter((row) => problemOf(row) !== row.error);
    expect(random.length).toBe(400);
    expect(differing).toEqual([]);
  });
});

describe("a pattern that was taken", () => {
  it.each(patterns.filter(({ error }) => error === null))(
    "does not take long in this engine either: $name",
    (row) => {
      if (CONDITIONS.has(row.name as string)) {
        return;
      }
      const pattern = compileBounded(row.pattern, MAX_LENGTH);
      const began = performance.now();
      for (const screen of ["a", "ab", " ", "0"]) {
        pattern.isIn(screen.repeat(MAX_SEARCHED_CHARS / screen.length));
      }
      // It is about a second for the worst, and a machine may be busy.
      expect(performance.now() - began).toBeLessThan(15_000);
    },
    20_000,
  );
});

describe("a pattern that nobody searches for", () => {
  const refusal = (pattern: string, maxLength = MAX_LENGTH): PatternError => {
    try {
      compileBounded(pattern, maxLength);
    } catch (error) {
      return error as PatternError;
    }
    throw new Error("it was taken");
  };

  it("says what is wrong", () => {
    const invalid = refusal("a(");
    expect(invalid).toBeInstanceOf(PatternError);
    expect([invalid.message, invalid.isCostly]).toEqual(["not a valid regex", false]);
    expect((invalid.cause as Error).message).toBe("missing ), unterminated subpattern at position 1");
    const costly = refusal(".*a.*b");
    expect([costly.message, costly.isCostly]).toEqual(["may take too long", true]);
  });

  it("is measured in characters", () => {
    expect(refusal("abcd", 3).message).toBe("longer than 3 characters");
    expect(compileBounded("\u{1f600}\u{1f600}\u{1f600}", 3).isIn("\u{1f600}")).toBe(false);
  });
});

describe("a search", () => {
  const text = "x".repeat(MAX_SEARCHED_CHARS);

  it("begins where it is told to, and says where it ends", () => {
    const pattern = compileBounded("a|^b", MAX_LENGTH);
    expect(pattern.findEnd("bca")).toBe(1);
    expect(pattern.findEnd("bca", 1)).toBe(3);
    expect(pattern.findEnd("bcb", 2)).toBeUndefined();
  });

  it("looks at the last part of a screen only", () => {
    const pattern = compileBounded("a", MAX_LENGTH);
    expect(pattern.isAtTheEndOf(`a${text.slice(1)}`)).toBe(true);
    expect(pattern.isAtTheEndOf(`a${text}`)).toBe(false);
    expect(pattern.isAtTheEndOf(`a${"\u{1f600}".repeat(MAX_SEARCHED_CHARS - 1)}`)).toBe(true);
    expect(pattern.isAtTheEndOf(`a${"\u{1f600}".repeat(MAX_SEARCHED_CHARS)}`)).toBe(false);
    expect(pattern.isAtTheEndOf(`a${"\uffff".repeat(MAX_SEARCHED_CHARS)}`)).toBe(false);
    expect(pattern.isAtTheEndOf(`a${"\uffff".repeat(MAX_SEARCHED_CHARS - 1)}`)).toBe(true);
    expect(pattern.isAtTheEndOf("")).toBe(false);
    expect(pattern.isAtTheEndOf("a")).toBe(true);
  });

  it("looks at the first part of a screen only", () => {
    const pattern = compileBounded("a$", MAX_LENGTH);
    expect(pattern.isAtTheBeginningOf(`${text.slice(1)}ax`)).toBe(true);
    expect(pattern.isAtTheBeginningOf(`${text}a`)).toBe(false);
    expect(pattern.isAtTheBeginningOf(`${"\u{1f600}".repeat(MAX_SEARCHED_CHARS - 1)}ax`)).toBe(true);
    expect(pattern.isAtTheBeginningOf(`${"\uffff".repeat(MAX_SEARCHED_CHARS)}a`)).toBe(false);
    expect(pattern.isAtTheBeginningOf("")).toBe(false);
    expect(pattern.isAtTheBeginningOf("a")).toBe(true);
  });

  it("goes through all of an output, one piece after the other", async () => {
    const pattern = compileBounded("ab{3000}c", MAX_LENGTH);
    const wanted = `a${"b".repeat(3000)}c`;
    for (const before of [0, 4000, 8000, 20_000]) {
      await expect(pattern.isInOutput("x".repeat(before) + wanted + text)).resolves.toBe(true);
      await expect(pattern.isInOutput("x".repeat(before) + wanted)).resolves.toBe(true);
    }
    await expect(pattern.isInOutput(text + text + text)).resolves.toBe(false);
    await expect(pattern.isInOutput("")).resolves.toBe(false);
  });

  it("never looks at more than one piece at once", async () => {
    const sizes: number[] = [];
    const expression = {
      lastIndex: 0,
      test(piece: string) {
        sizes.push(piece.length - this.lastIndex);
        return false;
      },
    };
    await new BoundedPattern(expression as RegExp).isInOutput(text + text);
    expect(sizes).toEqual([MAX_SEARCHED_CHARS, MAX_SEARCHED_CHARS, MAX_SEARCHED_CHARS]);
  });

  it("does not take the end of a piece for the end of the output", async () => {
    const pattern = compileBounded("a$", MAX_LENGTH);
    const piece = `${text.slice(1)}a`;
    await expect(pattern.isInOutput(`${piece}x`)).resolves.toBe(false);
    await expect(pattern.isInOutput(piece)).resolves.toBe(true);
    await expect(pattern.isInOutput(`${piece}\n`)).resolves.toBe(true);
  });

  it("lets others have their turn", async () => {
    let turns = 0;
    const timer = setInterval(() => {
      turns += 1;
    }, 0);
    await compileBounded("a", MAX_LENGTH).isInOutput(text.repeat(20));
    clearInterval(timer);
    expect(turns).toBeGreaterThan(3);
  });
});
