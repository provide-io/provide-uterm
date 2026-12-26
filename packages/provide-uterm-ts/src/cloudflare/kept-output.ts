//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What is kept of a frame among a session's events.
 *
 * The rules are the hosted server's for its events: what the terminal showed
 * is without its secrets before it is stored, so that nobody who reads the
 * events, now or later, and no webhook is one more way out for one. Whoever
 * watches the terminal sees it as it is.
 */

import { MAX_EVENT_DATA_CHARS } from "../defaults/defaults.ts";
import { carriesOutput, redactFrameFields } from "../hub/output-redaction.ts";
import { defaultRedactionRules } from "../redaction/index.ts";

const RULES = defaultRedactionRules();

/**
 * How much of a longer text is looked through, in characters: what is kept, and
 * as much again for a secret that begins there and ends after it.
 */
const LOOKED_THROUGH = 2 * MAX_EVENT_DATA_CHARS;

/** The frame as an event holds it. */
export function keptOf(frame: Record<string, unknown>): Record<string, unknown> {
  if (!carriesOutput(frame)) {
    return frame;
  }
  return frame.type === "term" ? { ...frame, data: printed(String(frame.data)) } : redactFrameFields(frame, RULES);
}

const redacted = (data: string): string => String(redactFrameFields({ type: "term", data }, RULES).data);

/**
 * What an event holds of what was printed.
 *
 * Redacted first and then cut: the other way round, the cut may leave the
 * first half of a password that no rule knows any more.
 */
function printed(text: string): string {
  // No character is longer than two units, so this has one more than is looked through, if there is.
  const characters = Array.from(text.slice(0, 2 * LOOKED_THROUGH + 2));
  if (characters.length <= LOOKED_THROUGH) {
    return Array.from(redacted(text)).slice(0, MAX_EVENT_DATA_CHARS).join("");
  }
  // It may end within a secret, and all before that may become short. Most go to the end of their word.
  const seen = characters.slice(0, LOOKED_THROUGH);
  const word = Math.max(seen.lastIndexOf(" "), seen.lastIndexOf("\n")) + 1;
  const whole = seen.slice(0, word > MAX_EVENT_DATA_CHARS ? word : LOOKED_THROUGH).join("");
  return Array.from(redacted(whole)).slice(0, MAX_EVENT_DATA_CHARS).join("");
}
