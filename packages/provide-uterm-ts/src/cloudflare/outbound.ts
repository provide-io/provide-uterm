//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where a session's object may send a request that somebody else named the address of.
 *
 * Port of `provide.uterm.cloudflare.do._outbound`.
 */

import { addressesInHost, classifyEgressAddress } from "../egress/egress.ts";
import { type IpAddress, ipAddress } from "../pycompat/index.ts";

/** What `fetch` reads as a slash, and others as a part of the host. */
const BACKSLASH_BEFORE_PATH = /^[^/?#]*(?:\/\/)?[^/?#]*\\/;

/**
 * Whether a URL names an address that is not on the internet, however it is spelt.
 *
 * The host is judged as `fetch` reads it, so an address in disguise is one
 * here too. What a name leads to is not looked up: Cloudflare connects a Worker
 * to no private address.
 *
 * @param url One that can be parsed.
 */
export function leadsInside(url: string): boolean {
  if (BACKSLASH_BEFORE_PATH.test(url)) {
    return true;
  }
  // An IPv6 address is in brackets, and nothing else has any.
  const host = new URL(url).hostname.replace(/[[\]]/g, "").replace(/\.$/, "");
  let address: string | undefined;
  try {
    // Of several, which only this machine's own name has, one tells enough.
    [address] = addressesInHost(host);
  } catch {
    return true;
  }
  return address === undefined
    ? // A name of a single part is one of the network that asks for it.
      !host.includes(".")
    : classifyEgressAddress(ipAddress(address) as IpAddress) !== "public";
}
