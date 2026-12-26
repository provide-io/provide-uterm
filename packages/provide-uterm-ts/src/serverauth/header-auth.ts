//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who a request is, in `header` mode.
 *
 * Port of `LocalIdentityProvider._principal_from_header_auth`. The headers are
 * a proxy's word for who it authenticated, so a caller has to have established
 * that the request came from that proxy before it asks this.
 */

import { canonicalTenantId } from "../auth/tenancy.ts";
import { pyStrip } from "../pycompat/index.ts";
import { ANONYMOUS_SUBJECT, anonymousPrincipal, type ServerPrincipal } from "./principal.ts";
import { filterKnownRoles } from "./roles.ts";

/** The subset of `auth.*` configuration the header path reads. */
export interface HeaderAuthSettings {
  principal_header: string;
  role_header: string;
  tenant_header: string;
  principal_cookie: string;
  role_cookie: string;
  tenant_cookie: string;
}

/**
 * What the principal cookie says for `name`, whatever characters a token has
 * put in it: a cookie carries printable ASCII. The percent sign is the escape,
 * so it is one itself. Half a character comes back as a question mark.
 */
export function nameInCookie(name: string): string {
  return name.replace(/\p{Surrogate}/gu, "?").replace(/[^ -~]|%/gu, encodeURIComponent);
}

/** The name in a principal cookie. What is no escape stays as it is. */
function nameFromCookie(value: string): string {
  return value.replace(/(?:%[0-9a-f]{2})+/gi, (escapes) => {
    const bytes = escapes
      .slice(1)
      .split("%")
      .map((digits) => Number.parseInt(digits, 16));
    return new TextDecoder("utf-8", { ignoreBOM: true }).decode(Uint8Array.from(bytes));
  });
}

/**
 * The principal a proxy asserted, or the one the cookies claim when it
 * asserted nothing.
 *
 * Cookies are the caller's own claim. Once any identity header is there, even
 * an empty one, the proxy has spoken, and what it left out stays absent
 * rather than being filled in from the caller's cookies.
 */
export function principalFromHeaders(
  headers: { get(name: string): string | null },
  cookies: Readonly<Record<string, string>>,
  settings: HeaderAuthSettings,
): ServerPrincipal {
  const proxySpoke = [settings.principal_header, settings.role_header, settings.tenant_header].some(
    (name) => headers.get(name) !== null,
  );
  const read = (header: string, cookie: string): string =>
    proxySpoke ? (headers.get(header) ?? "") : pyStrip(cookies[cookie] ?? "");

  const subject = read(settings.principal_header, settings.principal_cookie);
  const tenantText = read(settings.tenant_header, settings.tenant_cookie);
  const tenant = canonicalTenantId(tenantText);
  if (tenant === undefined && pyStrip(tenantText) !== "") {
    return anonymousPrincipal();
  }
  return {
    ...anonymousPrincipal(),
    subject_id: (proxySpoke ? subject : nameFromCookie(subject)) || ANONYMOUS_SUBJECT,
    tenant_id: tenant ?? null,
    roles: filterKnownRoles([read(settings.role_header, settings.role_cookie)]),
  };
}
