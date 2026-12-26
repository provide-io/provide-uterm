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

/** The frame as an event holds it. */
export function keptOf(frame: Record<string, unknown>): Record<string, unknown> {
  if (!carriesOutput(frame)) {
    return frame;
  }
  const kept = redactFrameFields(frame, RULES);
  if (frame.type !== "term") {
    return kept;
  }
  // Redacted whole and then cut: the other way round, the cut may leave the
  // first half of a password that no rule knows any more.
  const characters = Array.from(String(kept.data));
  return { ...kept, data: characters.slice(0, MAX_EVENT_DATA_CHARS).join("") };
}
