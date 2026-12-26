//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the log and the status say of a failure of a session. */

import { defaultRedactionRules, StreamRedactor } from "../redaction/index.ts";

const REDACTOR = new StreamRedactor(defaultRedactionRules());

/** What went wrong, in the words of `error`. They may hold a secret. */
export function rawErrorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * What went wrong, as `last_error` and the log carry it.
 *
 * Without secrets: a connector's error can quote what the connector was given.
 */
export function errorText(error: unknown): string {
  return REDACTOR.redact(rawErrorText(error));
}
