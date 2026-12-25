//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How any URL from the configuration may be shown.
 *
 * Port of `display_url` in `provide.uterm.server.connector_secrets`.
 */

import { bracketsAreValid, hostAndPortOf } from "../pycompat/index.ts";

/** What stands in for a credential. */
const MASK = "***";

/** What `urlsplit` drops: these in front, and those anywhere. */
const LEADING = /^[\x00-\x20]+/;
const DROPPED = /[\t\r\n]/g;

/** Scheme, authority, path, query and fragment, as `urlsplit` tells them apart. */
const PARTS = /^(?:([A-Za-z][A-Za-z0-9+.-]*):)?(?:\/\/([^/?#]*))?([^?#]*)(?:\?([^#]*))?(?:#(.*))?$/s;

/** Whether NFKC, which IDNA applies to a name, makes a delimiter of something in `netloc`. */
function hidesDelimiter(netloc: string): boolean {
  const text = netloc.replace(/[@:#?]/g, "");
  return /[/?#@:]/.test(text.normalize("NFKC"));
}

/** Whether `urlsplit` reads `netloc`, its port included. */
function isReadable(netloc: string): boolean {
  if (!bracketsAreValid(netloc) || hidesDelimiter(netloc)) {
    return false;
  }
  const { port } = hostAndPortOf(netloc);
  return port === null || (/^[0-9]+$/.test(port) && Number(port) <= 65535);
}

/**
 * A URL as viewers and logs may see it.
 *
 * The user info, query and fragment are where an endpoint's credentials live,
 * so each is masked when present; scheme, host, port and path stay readable.
 * One that cannot be read is masked whole: a password with a `/` in it, for
 * instance, ends up where the port is looked for.
 */
export function displayUrl(url: string): string {
  const [, scheme, netloc, path, query, fragment] = PARTS.exec(
    url.replace(LEADING, "").replace(DROPPED, ""),
  ) as unknown as [string, string | undefined, string | undefined, string, string | undefined, string | undefined];
  if (netloc !== undefined && !isReadable(netloc)) {
    return MASK;
  }
  const at = netloc?.lastIndexOf("@") ?? -1;
  return [
    scheme === undefined ? "" : `${scheme.toLowerCase()}:`,
    netloc === undefined ? "" : `//${at === -1 ? netloc : `${MASK}${netloc.slice(at)}`}`,
    path,
    query ? `?${MASK}` : "",
    fragment ? `#${MASK}` : "",
  ].join("");
}
