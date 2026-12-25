//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The `security.egress_proxy_url` setting: what it may say, and how it is shown.
 *
 * Port of `provide.uterm.server.egress_proxy`.
 */

import { type IpAddress, ipAddress } from "../pycompat/index.ts";
import { addressesInHost, classifyEgressAddress } from "./egress.ts";

const FIELD = "security.egress_proxy_url";
const CONTROL_SPACE_OR_BACKSLASH = /[\x00-\x20\x7f\\]/;

/** Scheme, authority, path, and what follows it, as `urlsplit` tells them apart. */
const PARTS = /^(?:([^:/?#]*):)?(?:\/\/([^/?#]*))?([^?#]*)(.*)$/s;

/** Host and port, behind any credentials. */
const HOST_AND_PORT = /^(?:\[([^[\]]*)\]|([^:[\]]*))(?::(.*))?$/;

/** Why a proxy may not be at `host`, or nothing when it may. */
function hostComplaint(host: string): string | undefined {
  const complaint = `${FIELD} host is not allowed`;
  try {
    const addresses = addressesInHost(host).map((text) => ipAddress(text) as IpAddress);
    return addresses.some((address) => classifyEgressAddress(address) === "metadata") ? complaint : undefined;
  } catch {
    return complaint;
  }
}

/**
 * Why `value` does not name an HTTP proxy, or nothing when it does.
 *
 * The address is the operator's choice, so it may be private or loopback; a
 * cloud-metadata address is never one. No message quotes any part of the
 * value: what is wrong with it may be that its password is in the wrong place.
 */
export function egressProxyUrlComplaint(value: string): string | undefined {
  if (CONTROL_SPACE_OR_BACKSLASH.test(value)) {
    return `${FIELD} must not contain spaces, control characters or backslashes`;
  }
  const [, scheme, authority = "", path, rest] = PARTS.exec(value) as RegExpExecArray;
  const at = authority.lastIndexOf("@");
  const parts = HOST_AND_PORT.exec(authority.slice(at + 1));
  const bracketed = parts?.[1];
  const host = bracketed ?? parts?.[2];
  const port = parts?.[3] ?? "";
  const written = host !== undefined && (bracketed === undefined || ipAddress(bracketed)?.version === 6);
  if (!written || !(port === "" || (/^\d+$/.test(port) && Number.parseInt(port, 10) <= 65535))) {
    return `${FIELD} must be http(s)://host:port with a valid port`;
  }
  if (!/^https?$/i.test(String(scheme))) {
    return `${FIELD} must use http or https`;
  }
  if (host === "" || authority.indexOf("@") !== at) {
    return `${FIELD} must include a host`;
  }
  if (Number(port) === 0) {
    return `${FIELD} must include a port between 1 and 65535`;
  }
  if ((path !== "" && path !== "/") || rest !== "") {
    return `${FIELD} must not have a path, a query or a fragment`;
  }
  return hostComplaint(host);
}

/** A proxy URL as it may be shown: the credentials, if it has any, are `***`. */
export function maskEgressProxyUrl(value: string): string {
  const at = value.lastIndexOf("@");
  return at === -1 ? value : `${value.slice(0, value.indexOf("://"))}://***${value.slice(at)}`;
}
