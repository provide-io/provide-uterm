//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The configurations that validate and are still not safe to start. */

import { describe, expect, it } from "vitest";
import { encodeJwt } from "../serverauth/index.ts";
import { type BootstrappedServer, bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";

const PUBLIC_KEY = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE\n-----END PUBLIC KEY-----\n";
const LONG = "x".repeat(32);

const start = (secret: string | null, host = "127.0.0.1", auth: Record<string, unknown> = {}): BootstrappedServer =>
  bootstrapServer({
    document: { server: { host }, auth: { mode: "jwt", jwt_public_key_pem: secret, ...auth } },
  });

describe("the secret tokens are verified with", () => {
  it.each([PUBLIC_KEY, `\n  ${PUBLIC_KEY}`])("is no public key, even on a loopback address", (key) => {
    // Were it taken, whoever has read the key could sign a token with it.
    expect(encodeJwt({ sub: "mallory", roles: ["admin"] }, key)).not.toBe("");
    expect(() => start(key)).toThrow(ServerBootstrapError);
    expect(() => start(key)).toThrow(
      new ServerBootstrapError(
        "auth.jwt_public_key_pem holds a PEM key, which this server would use as an HS256 secret: anybody who " +
          "knows the public key could forge a token. It verifies HS256 only; set a shared secret",
      ),
    );
  });

  const PLACEHOLDER = "auth.jwt_public_key_pem uses a known placeholder value; set a real HS256 shared secret";
  const SHORT = "auth.jwt_public_key_pem is an HMAC shared secret shorter than 32 characters";

  it.each([
    ["key", PLACEHOLDER],
    ["token", PLACEHOLDER],
    ["secret", PLACEHOLDER],
    [" Secret123 ", PLACEHOLDER],
    ["dummy-token", PLACEHOLDER],
    ["dummy-secret", PLACEHOLDER],
    ["worker-token", PLACEHOLDER],
    ["worker-secret", PLACEHOLDER],
    ["jwt-secret", PLACEHOLDER],
    ["jwt-secret-key", PLACEHOLDER],
    [`${LONG}-CHANGE-ME`, PLACEHOLDER],
    [`${LONG}-changeme`, PLACEHOLDER],
    [`${LONG}-placeholder`, PLACEHOLDER],
    [`${LONG}-replace-me`, PLACEHOLDER],
    [`REPLACE_WITH_${LONG}`, PLACEHOLDER],
    [`replace-with-${LONG}`, PLACEHOLDER],
    [LONG.slice(1), SHORT],
  ])("is not %j where others can reach the server", (secret, complaint) => {
    expect(() => start(secret, "0.0.0.0")).toThrow(new ServerBootstrapError(complaint));
    expect(() => start(secret, "127.0.0.1", { require_jwt_in_production: true })).toThrow(
      new ServerBootstrapError(complaint),
    );
    expect(() => start(secret)).not.toThrow();
  });

  it.each([LONG, `the-secret-token-${LONG}`, null, ""])("may be %j there", (secret) => {
    expect(() => start(secret, "0.0.0.0")).not.toThrow();
  });
});

describe("the relaxed response headers", () => {
  const serve = (host: string, security: Record<string, unknown>) =>
    bootstrapServer({ document: { server: { host }, auth: { mode: "jwt" }, security } });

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
    expect(() => serve("localhost", { mode: "dev" })).not.toThrow();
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
