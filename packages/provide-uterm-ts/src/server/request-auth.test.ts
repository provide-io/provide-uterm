//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who a request is from, by what it carries. */

import { describe, expect, it } from "vitest";
import { encodeJwt } from "../serverauth/index.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { cookieValue, requestPrincipal, upgradePrincipal } from "./request-auth.ts";

const NOW = 1_700_000_000;
const { auth } = bootstrapServer({ document: { auth: { ...JWT_AUTH, token_cookie: "session" } }, now: () => NOW });
const options = { auth, now: () => NOW };
const token = (sub: string) =>
  encodeJwt({ sub, roles: ["admin"], iss: "provide-uterm", aud: "provide-uterm-server", exp: NOW + 60 }, JWT_SECRET);

const as = (headers: Record<string, string>) => requestPrincipal(new Headers(headers), options).subject_id;

describe("a request", () => {
  it("is from whoever its token names, in the header before the cookie", () => {
    expect(as({ Authorization: `Bearer ${token("header")}`, Cookie: `session=${token("cookie")}` })).toBe("header");
    expect(as({ Cookie: `session=${token("cookie")}` })).toBe("cookie");
  });

  it.each([{}, { Cookie: "session=" }, { Cookie: "session=x" }, { Authorization: "Bearer x" }])(
    "is nobody's with %j",
    (headers) => {
      expect(as(headers as Record<string, string>)).toBe("anonymous");
    },
  );

  it("is not a worker's, whatever it asks for but a worker's socket", () => {
    const headers = new Headers({ Authorization: `Bearer ${JWT_AUTH.worker_bearer_token}` });
    expect(requestPrincipal(headers, options).subject_id).toBe("anonymous");
    expect(upgradePrincipal(headers, "/ws/browser/s/term", options).subject_id).toBe("anonymous");
    const worker = upgradePrincipal(headers, "/ws/worker/s/term", options);
    expect([worker.subject_id, [...worker.roles], [...worker.scopes]]).toEqual(["worker", ["admin"], ["*"]]);
    expect(upgradePrincipal(new Headers(), "/ws/worker/s/term", options).subject_id).toBe("anonymous");
  });

  it("is not a worker's where no token was set for them", () => {
    const { worker_bearer_token: _none, ...rest } = auth as typeof options.auth & { worker_bearer_token: string };
    const headers = new Headers({ Authorization: "Bearer " });
    expect(upgradePrincipal(headers, "/ws/worker/s/term", { ...options, auth: rest }).subject_id).toBe("anonymous");
  });
});

describe("a cookie", () => {
  it.each([
    ["a=1; b=2", "b", "2"],
    ['a="1"', "a", "1"],
    ["a=1=2", "a", "1=2"],
    ["a", "a", undefined],
    ["a=1", "c", undefined],
    ["a=1", null, undefined],
  ])("in %j named %j is %j", (header, name, value) => {
    expect(cookieValue(new Headers({ Cookie: header }), name)).toBe(value);
  });
});
