//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session may be called, and how it is found in a path.
 *
 * Port of `provide.uterm.cloudflare._session_ids`.
 */

/**
 * A session's id in a path: letters, digits, `_` and `-` of any script.
 *
 * For a pattern with the `u` flag. A number that is no digit, such as `²`, is
 * none of them.
 */
export const SESSION_ID = "[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200}";

const WHOLE_ID = new RegExp(`^${SESSION_ID}$`, "u");

/** In UTF-8, as on the hosted server. A key of the registry has room for 512. */
const MAX_SESSION_ID_BYTES = 200;

/** Whether there can be a session of this name, which is one that a path can say. */
export function namesASession(sessionId: string): boolean {
  return WHOLE_ID.test(sessionId) && Buffer.byteLength(sessionId) <= MAX_SESSION_ID_BYTES;
}

/** What the name of every session begins with that is a shell in its object. */
export const SHELL_PREFIX = "ushell-";

/**
 * Whether the object of this name runs commands, which only an admin may have it do.
 *
 * They reach every session and the registry, and ask nobody. So it does not
 * matter whose the session is, who may see it, who has a link, or whether the
 * registry knows it.
 */
export function isAShell(sessionId: string): boolean {
  return sessionId.startsWith(SHELL_PREFIX);
}

/** `urllib.parse.unquote`: what stands for no byte stays as it is, and bytes that are no text are shown as such. */
export function unquote(text: string): string {
  return text.replace(/(?:%[\da-f]{2})+/gi, (bytes) => Buffer.from(bytes.replaceAll("%", ""), "hex").toString("utf-8"));
}

/**
 * The path that was asked for, as the caller wrote it before it was encoded.
 *
 * The Worker and the object behind it both read it here, so that the object
 * never takes for one route what the Worker let through as another.
 */
export function pathOf({ url }: { url: string }): string {
  return unquote(new URL(url).pathname);
}
