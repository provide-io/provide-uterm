//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The cookies a browser sends, as the reference's framework reads them. */

import { pyStrip } from "../pycompat/index.ts";

/** Undo the quoting of a value: `\ooo` is a byte in octal, and `\x` is `x`. */
function unquoted(value: string): string {
  return value.length < 2 || !value.startsWith('"') || !value.endsWith('"')
    ? value
    : value
        .slice(1, -1)
        .replace(/\\(?:([0-3][0-7][0-7])|(.))/g, (_all, octal: string | undefined, other: string) =>
          octal === undefined ? other : String.fromCharCode(Number.parseInt(octal, 8)),
        );
}

/** Every cookie by its name. Of two of one name, the later one. */
export function cookiesOf(headers: { get(name: string): string | null }): ReadonlyMap<string, string> {
  const cookies = new Map<string, string>();
  for (const pair of (headers.get("cookie") ?? "").split(";")) {
    const equals = pair.indexOf("=");
    const [name, value] = [pair.slice(0, Math.max(equals, 0)), pair.slice(equals + 1)].map(pyStrip) as [string, string];
    if (name !== "" || value !== "") {
      cookies.set(name, unquoted(value));
    }
  }
  return cookies;
}
