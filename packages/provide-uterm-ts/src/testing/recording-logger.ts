//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A logger that keeps what it is told. */

import type { Logger } from "../telemetry/index.ts";

type Fields = Record<string, unknown>;

/** One line of a log. */
export interface LoggedLine {
  level: string;
  event: string;
  fields: Fields;
}

/** A logger, and its lines. */
export function recording(): { logger: Logger; lines: LoggedLine[]; events(event: string): Fields[] } {
  const lines: LoggedLine[] = [];
  const at = (level: string) => (fields: Fields, event: string) => void lines.push({ level, event, fields });
  const logger = { debug: at("debug"), info: at("info"), warn: at("warn"), error: at("error") } as unknown as Logger;
  return { logger, lines, events: (event) => lines.filter((line) => line.event === event).map(({ fields }) => fields) };
}
