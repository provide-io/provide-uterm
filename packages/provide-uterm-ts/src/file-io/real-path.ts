//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where a path really leads. */

import { lstatSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";

/** Whether something is at `path`, be it a link that leads nowhere. */
function isThere(path: string): boolean {
  return lstatSync(path, { throwIfNoEntry: false }) !== undefined;
}

/**
 * `path` with every link in it followed, as far as it exists.
 *
 * Nothing when it cannot be told where it leads: through a link to nowhere, or
 * a directory nobody may look into.
 */
export function realPath(path: string): string | undefined {
  try {
    const absolute = resolve(path);
    if (!isThere(absolute)) {
      const parent = realPath(dirname(absolute));
      return parent === undefined ? undefined : join(parent, basename(absolute));
    }
    return realpathSync(absolute);
  } catch {
    return undefined;
  }
}

/** Whether `path` is below `directory`. Both are real. */
export function isBelow(path: string, directory: string): boolean {
  const way = relative(directory, path);
  return way !== "" && way !== ".." && !way.startsWith(`..${sep}`) && !isAbsolute(way);
}
