//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a caller wants to see on the screen before anything is typed.
 *
 * Port of `compile_expect_regex` and `snapshot_matches` from
 * `provide.uterm.server.bridge.rest_helpers`.
 */

import { extractPromptId, MAX_EXPECT_REGEX_LEN, PromptRegexError } from "../hub/rest-helpers.ts";
import { type BoundedPattern, compileBounded, type PatternError } from "../patterns/index.ts";

/** What the screen has to be. One of them is given at least. */
export interface ScreenGuard {
  /** Empty if any prompt will do. */
  promptId: string;
  pattern: BoundedPattern | undefined;
}

/**
 * The pattern that a caller waits for on the screen. An empty one is none.
 *
 * @throws {PromptRegexError} When it is too long, may take long, or is no pattern.
 */
export function compileGuard(pattern: string, flags = 0): BoundedPattern | undefined {
  if (pattern === "") {
    return undefined;
  }
  const refuse = (message: string, kind: PromptRegexError["kind"]) =>
    new PromptRegexError(message, kind, MAX_EXPECT_REGEX_LEN);
  if (Array.from(pattern).length > MAX_EXPECT_REGEX_LEN) {
    throw refuse("expect_regex too long", "too_long");
  }
  try {
    return compileBounded(pattern, MAX_EXPECT_REGEX_LEN, flags);
  } catch (error) {
    const { message, isCostly, cause } = error as PatternError;
    throw isCostly
      ? refuse(`unsafe expect_regex: ${message}`, "unsafe")
      : refuse(`invalid expect_regex: ${(cause as Error).message}`, "invalid");
  }
}

/** Whether a screen is there that has what is expected. The pattern is looked for at its end, where a prompt is. */
export function isExpected(screen: Record<string, unknown> | undefined, { promptId, pattern }: ScreenGuard): boolean {
  return (
    screen !== undefined &&
    (promptId === "" || extractPromptId(screen) === promptId) &&
    (pattern === undefined || pattern.isAtTheEndOf(String(screen.screen)))
  );
}
