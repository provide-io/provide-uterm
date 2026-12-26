//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which file a `control_plane.database_url` names.
 *
 * Port of `resolve_database_path` of the Python module
 * `provide.uterm.control.plane.sqlite.connection`. No error quotes the URL,
 * which may carry a password.
 */

import { ControlPlaneConnectionError } from "./errors.ts";

/** The database that ends with its connection. */
export const IN_MEMORY = ":memory:";

const SQLITE_URL = /^sqlite(?:\+aiosqlite)?:(?:\/\/([^/?#]*))?([^?#]*)/i;
/** One letter is a Windows drive, and with a separator before the colon it is a path. */
const OTHER_URL = /^(?![^/\\]:\/\/)[^/\\]*?:\/\//;
const DRIVE = /^[a-z]:$/i;
/** `sqlite:///C:/db` has the path `/C:/db`; the drive is its root. */
const ROOTED_DRIVE = /^\/(?=[a-z]:(?:[/\\]|$))/i;

/** `text` with its `%XX` read, and an incomplete one as it is written. */
function percentDecoded(text: string): string {
  return text.replace(/(?:%[0-9a-f]{2})+/gi, (escapes) =>
    Buffer.from(escapes.replaceAll("%", ""), "hex").toString("utf8"),
  );
}

/**
 * The path a SQLite URL or path names, or {@link IN_MEMORY}.
 *
 * @throws {ControlPlaneConnectionError} If it is the URL of another kind of
 *   database: taken for a path, it would make directories named after its parts.
 */
export function databasePath(url: string): string {
  if (url === IN_MEMORY || url === "file::memory:") {
    return IN_MEMORY;
  }
  const [sqlite, host = "", rawPath = ""] = SQLITE_URL.exec(url) ?? [];
  if (sqlite === undefined) {
    if (OTHER_URL.test(url)) {
      throw new ControlPlaneConnectionError(
        "the database URL is of no kind the sqlite backend opens " +
          "(use a path or the 3-slash form, e.g. sqlite:///path/to/db)",
      );
    }
    return url;
  }
  const path = percentDecoded(rawPath);
  if (host === IN_MEMORY) {
    return IN_MEMORY;
  }
  if (DRIVE.test(host)) {
    // Two slashes where three were meant.
    return `${host}${path}`;
  }
  if (host !== "") {
    throw new ControlPlaneConnectionError(
      "sqlite URL has an unsupported host component (use the 3-slash form, e.g. sqlite:///path/to/db)",
    );
  }
  return path === "" || path === "/:memory:" || path === IN_MEMORY ? IN_MEMORY : path.replace(ROOTED_DRIVE, "");
}
