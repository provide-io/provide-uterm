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

/** After what a new word or a new secret begins: a blank, what ends the value of a setting, or a secret taken out. */
const END = /[ \n,;&]|REDACTED\]/g;

/** The frame as an event holds it. */
export function keptOf(frame: Record<string, unknown>): Record<string, unknown> {
  if (!carriesOutput(frame)) {
    return frame;
  }
  return frame.type === "term" ? { ...frame, data: printed(String(frame.data)) } : redactFrameFields(frame, RULES);
}

const redacted = (data: string): string => String(redactFrameFields({ type: "term", data }, RULES).data);
const cut = (text: string): string => Array.from(text).slice(0, MAX_EVENT_DATA_CHARS).join("");

function upToLastEnd(text: string): string {
  let end = 0;
  for (const { 0: found, index } of text.matchAll(END)) {
    end = index + found.length;
  }
  return text.slice(0, end);
}

/**
 * What an event holds of what was printed.
 *
 * Redacted first and then cut: the other way round, the cut may leave the
 * first half of a password that no rule knows any more.
 */
function printed(text: string): string {
  const characters = Array.from(text);
  if (characters.length <= LOOKED_THROUGH) {
    return cut(redacted(text));
  }
  // This may end within a secret, of which no rule knows the half. That is far
  // behind what is kept, unless what is before it became short.
  const kept = redacted(characters.slice(0, LOOKED_THROUGH).join(""));
  return cut(Array.from(kept).length < LOOKED_THROUGH ? upToLastEnd(kept) : kept);
}
