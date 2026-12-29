//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The configurations that validate and are still not safe to start. */

import { describe, expect, it } from "vitest";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";
import { type GuardedAuthSettings, unsignedIdentityComplaint } from "./config-guards.ts";

describe("the relaxed response headers", () => {
  const serve = (host: string, security: Record<string, unknown>) =>
    bootstrapServer({ document: { server: { host }, auth: JWT_AUTH, security } });

  it("are not served where others can reach the server, unless somebody says so", () => {
    expect(() => serve("Example.COM ", { mode: "dev" })).toThrow(
      new ServerBootstrapError(
        "security.mode='dev' on a non-loopback bind ('example.com') strips HSTS/CSP/X-Frame-Options, " +
          "disabling clickjacking/transport/content-injection protection. Use security.mode='strict', or set " +
          "security.dev_mode_acknowledged=true to intentionally serve the relaxed header set on a routable host.",
      ),
    );
    expect(() => serve("example.com", { mode: "dev", dev_mode_acknowledged: true })).not.toThrow();
    expect(() => serve("example.com", {})).not.toThrow();
    // The names of this machine are these, and no other one for it.
    for (const [host, starts] of [
      [" LOCALHOST\n", true],
      ["::1", true],
      ["127.0.0.1", true],
      ["127.0.0.2", false],
      ["[::1]", false],
    ] as const) {
      const start = expect(() => serve(host, { mode: "dev" }), host);
      if (starts) {
        start.not.toThrow();
      } else {
        start.toThrow("security.mode='dev' on a non-loopback bind");
      }
    }
  });
});

describe("the response headers", () => {
  it("go out with every answer, a refusal included, and leave its own alone", async () => {
    const { app } = bootstrapServer({ document: { security: { hsts: "", csp: "default-src 'none'" } } });
    for (const [path, status] of [
      ["/healthz", 200],
      ["/api/sessions", 401],
      ["/nowhere", 404],
    ] as const) {
      const answer = await app.handle(new Request(`http://127.0.0.1:0${path}`));
      expect(answer.status).toBe(status);
      expect(answer.headers.get("content-type")).toBe("application/json");
      expect(answer.headers.get("content-security-policy")).toBe("default-src 'none'");
      expect(answer.headers.get("x-content-type-options")).toBe("nosniff");
      expect(answer.headers.has("strict-transport-security")).toBe(false);
    }
  });
});

it("identifies the unsigned webhook setting only for the provider that uses it", () => {
  const auth = {
    ...(SERVER_CONFIG_DEFAULTS.auth as GuardedAuthSettings),
    identity_provider: "webhook",
    webhook_idp_require_signed_response: false,
  };
  expect(unsignedIdentityComplaint(auth, "production", "example.test")).toBe(
    "environment='production' on a non-loopback bind refuses " +
      "auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: " +
      "an unsigned IdP response can be forged in transit to mint any principal. Set " +
      "auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set " +
      "environment='dev' to intentionally accept the unverified-response behaviour.",
  );
  expect(
    unsignedIdentityComplaint({ ...auth, identity_provider: "local" }, "production", "example.test"),
  ).toBeUndefined();
  expect(
    unsignedIdentityComplaint({ ...auth, webhook_idp_require_signed_response: true }, "production", "example.test"),
  ).toBeUndefined();
});
