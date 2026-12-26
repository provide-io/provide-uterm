//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { Char } from "./char.ts";
import { charWidth } from "./width.ts";

/**
 * A row as text, with absent cells shown as blanks. The cell after a wide
 * character is left out, whatever it holds, as the reference leaves it out;
 * the empty second cell of a wide character whose first cell was overwritten
 * is drawn as nothing.
 */
export function rowText(row: ReadonlyMap<number, Char>, cols: number): string {
  let line = "";
  let afterWide = false;
  for (let x = 0; x < cols; x += 1) {
    if (afterWide) {
      afterWide = false;
      continue;
    }
    const data = row.get(x)?.data ?? " ";
    afterWide = data !== "" && charWidth(data) === 2;
    line += data;
  }
  return line;
}
