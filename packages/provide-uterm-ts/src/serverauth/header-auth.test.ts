//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { anonymousPrincipal, type HeaderAuthSettings, nameInCookie, principalFromHeaders } from "./index.ts";

interface HeaderCase {
  name: string;
  headers: Record<string, string>;
  cookies: Record<string, string>;
  subject: string;
  roles: string[];
  tenant: string | null;
}

const cases = loadGolden<{ header_mode: HeaderCase[] }>("security_identity_golden.json").header_mode;

/** A lookup over a plain record, which is what `Headers` gives. */
function lookup(values: Record<string, string>): { get(name: string): string | null } {
  return { get: (name) => values[name] ?? null };
}

describe("header auth mode", () => {
  const settings = SERVER_CONFIG_DEFAULTS.auth as HeaderAuthSettings;

  it.each(cases)("$name", ({ headers, cookies, subject, roles, tenant }) => {
    const principal = principalFromHeaders(lookup(headers), cookies, settings);
    expect(principal.subject_id).toBe(subject);
    expect([...principal.roles].sort()).toEqual(roles);
    expect(principal.tenant_id).toBe(tenant);
  });

  it("takes a caller with an unusable tenant for nobody", () => {
    const headers = { "x-uterm-principal": "alice", "x-uterm-role": "admin", "x-uterm-tenant": "not a tenant" };
    expect(principalFromHeaders(lookup(headers), {}, settings)).toEqual(anonymousPrincipal());
  });

  it("knows nobody whom the proxy gives a role and no name", () => {
    const cookies = { uterm_principal: "mallory" };
    expect(principalFromHeaders(lookup({ "x-uterm-role": "admin" }), cookies, settings).subject_id).toBe("anonymous");
  });

  it.each([
    ["alice", "alice"],
    ["hé ~", "h%C3%A9 ~"],
    ["100%", "100%25"],
    ["\ufeffa€", "%EF%BB%BFa%E2%82%AC"],
    ["😀\n", "%F0%9F%98%80%0A"],
  ])("reads the name %j back from a cookie", (name, cookie) => {
    expect(nameInCookie(name)).toBe(cookie);
    expect(principalFromHeaders(lookup({}), { uterm_principal: cookie }, settings).subject_id).toBe(name);
  });

  it("puts a question mark for half a character", () => {
    expect(nameInCookie("a\ud83d")).toBe("a?");
  });

  it.each([
    ["a%2", "a%2"],
    ["%zz%41", "%zzA"],
    ["%c3%A9", "é"],
    ["%C3", "\ufffd"],
  ])("keeps of the cookie %j what is no escape", (cookie, name) => {
    expect(principalFromHeaders(lookup({}), { uterm_principal: cookie }, settings).subject_id).toBe(name);
  });

  it("reads a blank cookie as none", () => {
    expect(principalFromHeaders(lookup({}), { uterm_principal: "  " }, settings).subject_id).toBe("anonymous");
  });
});
