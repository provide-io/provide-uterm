//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How any URL from the configuration may be shown.
 *
 * Port of `provide.uterm.shown_url`.
 */

import { inspect } from "node:util";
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

/** A URL in its parts. What it does not have is undefined, or an empty path. */
interface UrlParts {
  scheme: string | undefined;
  netloc: string | undefined;
  path: string;
  query: string | undefined;
  fragment: string | undefined;
}

/** Take a URL apart, readable or not. */
function splitUrl(url: string): UrlParts {
  const [, scheme, netloc, path, query, fragment] = PARTS.exec(
    url.replace(LEADING, "").replace(DROPPED, ""),
  ) as unknown as [string, string | undefined, string | undefined, string, string | undefined, string | undefined];
  return { scheme: scheme?.toLowerCase(), netloc, path, query, fragment };
}

/** A URL without its credentials, and with `mask` wherever one stood. */
function show(url: string, mask: string): string {
  const { scheme, netloc, path, query, fragment } = splitUrl(url);
  // An `@` after the host: a user name or a password with a `/`, `?` or `#` in
  // it ended the host early, and what looks like host, port and path is part of it.
  const misread = [path, query, fragment].some((part) => part?.includes("@"));
  if (misread || (netloc !== undefined && !isReadable(netloc))) {
    return MASK;
  }
  const at = netloc?.lastIndexOf("@") ?? -1;
  return [
    scheme === undefined ? "" : `${scheme}:`,
    netloc === undefined ? "" : `//${at === -1 ? "" : mask && `${mask}@`}${netloc.slice(at + 1)}`,
    path,
    query && mask && `?${mask}`,
    fragment && mask && `#${mask}`,
  ].join("");
}

/**
 * A URL as viewers and logs may see it.
 *
 * The user info, query and fragment are where an endpoint's credentials live,
 * so each is masked when present; scheme, host, port and path stay readable.
 * One that cannot be read is masked whole, and so is one with an `@` after the
 * host: a password with a `/` in it ends the host early.
 */
export function displayUrl(url: string): string {
  return show(url, MASK);
}

/** The scheme, host, port and path of a URL, or {@link displayUrl}'s mask when it cannot be read. */
export function endpointUrl(url: string): string {
  return show(url, "");
}

/** Every part of a URL that may hold a credential, as a text quoting the URL has it. */
function credentialParts(url: string): string[] {
  const { netloc, query, fragment } = splitUrl(url);
  return [netloc?.slice(0, netloc.lastIndexOf("@") + 1), query && `?${query}`, fragment && `#${fragment}`].filter(
    (part) => part !== undefined && part !== "",
  ) as string[];
}

/**
 * What an error about `url` may give as its cause.
 *
 * That is `cause` itself, unless it quotes a part of the URL that may hold a
 * credential: in its message, or in whatever else is seen of it when it is
 * printed. Then it is its message without the URL, or nothing if that does not
 * help. Nothing also when the URL cannot be read: any piece of it that is
 * quoted, as a port say, may be part of a password.
 */
export function causeWithoutUrl(cause: unknown, url: string): unknown {
  const shown = endpointUrl(url);
  if (shown === MASK) {
    return undefined;
  }
  // As it was given, and as a parser writes it.
  const spellings = [url, URL.parse(url)?.href ?? url];
  const secrets = spellings.flatMap(credentialParts);
  const quotes = (text: string): boolean => secrets.some((secret) => text.includes(secret));
  if (!quotes(inspect(cause))) {
    return cause;
  }
  const reason = spellings.reduce((text, spelling) => text.replaceAll(spelling, shown), String(cause));
  return quotes(reason) ? undefined : new Error(reason);
}

/**
 * `text` with the credentials of a URL it quotes masked.
 *
 * For what another library says of a URL, where the URL itself is not at hand.
 * Such a text ends with it. When something follows, that may as well be more of
 * the URL, so all of it is masked.
 */
export function quoteNoCredentials(text: string): string {
  return text.replace(/[a-z][a-z0-9+.-]*:\/\/.*/is, (quoted) => {
    if (!/[@?#]/.test(quoted)) {
      return quoted;
    }
    return /\s/.test(quoted) ? MASK : displayUrl(quoted);
  });
}
