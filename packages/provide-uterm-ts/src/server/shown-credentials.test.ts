//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server says of the URLs it is configured with, at startup and after. */

import { describe, expect, it } from "vitest";
import { parseTomlDocument } from "../serverconfig/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { WebhookInputPolicyGate } from "./input-policy.ts";

const SECRET = "hunter2"; // pragma: allowlist secret
const at = (scheme: string): string => `${scheme}://ops:${SECRET}@db.example/uterm`;

/** Start a server that `starts` or does not, and give every word it logged or refused with. */
function said(document: Record<string, unknown>, starts = false): string {
  const words: unknown[] = [];
  let started = false;
  const log = (...entry: unknown[]): void => void words.push(entry);
  const logger: Logger = { trace: log, debug: log, info: log, warn: log, error: log, child: () => logger };
  try {
    bootstrapServer({ document, logger });
    started = true;
  } catch (error) {
    words.push(String(error), (error as Error).stack, String((error as Error).cause));
  }
  expect(started, "a server that says so little because it did not start").toBe(starts);
  return JSON.stringify(words);
}

/** What a server that verifies with a key set is configured with. */
const JWKS = { ...JWT_AUTH, jwt_public_key_pem: null, jwt_algorithms: ["RS256"] };

describe("a URL with credentials in it", () => {
  it.each([
    ["control_plane.database_url", { control_plane: { backend: "sqlite", database_url: at("postgresql") } }],
    ["control_plane.database_url", { control_plane: { database_url: [at("postgresql")] } }],
    ["auth.webhook_idp_url", { auth: { webhook_idp_url: at("http") } }],
    ["auth.jwt_jwks_url", { auth: { ...JWKS, jwt_jwks_url: at("http") } }],
    ["auth.jwt_jwks_url", { auth: { ...JWKS, jwt_jwks_url: `https://ops:${SECRET}/2@idp.example` } }],
    ["governance.policy_webhook_url", { governance: { policy_webhook_url: at("http") } }],
    ["governance.telemetry_webhook_url", { governance: { telemetry_webhook_url: at("http") } }],
    ["recording.webhook_url", { recording: { webhook_url: at("http") } }],
    ["pam.relay_url", { pam: { relay_url: at("http") } }],
    ["security.egress_proxy_url", { security: { egress_proxy_url: at("http") } }],
    ["security.egress_proxy_url", { security: { egress_proxy_url: at("socks5") } }],
  ])("%s is named and not quoted", (name, document) => {
    const words = said(document);
    const [section, field] = name.split(".") as [string, string];
    expect(words).toContain(section);
    expect(words).toContain(field);
    expect(words).not.toContain(SECRET);
  });

  it.each([[{ pam: { relay_url: at("https") } }], [{ pam: { capture_owner_hook_url: at("https") } }]])(
    "is not quoted by a server that takes it: %#",
    (document) => {
      expect(said(document, true)).not.toContain(SECRET);
    },
  );

  it("is not quoted by the policy gate that cannot reach it", async () => {
    const gate = new WebhookInputPolicyGate({
      url: at("https"),
      egressProxyUrl: `http://ops:${SECRET}@proxy.example:3128`,
      timeoutS: 1,
      resolve: () => Promise.reject(new Error("no such host")),
    });
    const context = {
      workerId: "w1",
      clientId: "alice",
      tenantId: null,
      sessionTenantId: null,
      role: null,
      action: "input",
      metadata: {},
    };
    expect(JSON.stringify(await gate.interceptInput("ls\n", context))).not.toContain(SECRET);
  });
});

describe("a configuration that is not TOML", () => {
  it.each([
    [`[control_plane]\ndatabase_url = "${at("postgresql")}" x\n`, "line 2, column 60"],
    [`[control_plane]\ndatabase_url = ${at("postgresql")}\n`, "line 2, column 16"],
    [`[control_plane]\ndatabase_url = "${at("postgresql")}"\nbackend = \n`, "line 3, column 11"],
  ])("is refused by where it is wrong, and not by what it says", (text, where) => {
    expect(() => parseTomlDocument(text)).toThrow(new RegExp(`^invalid TOML: [a-z :-]+ \\(at ${where}\\)$`));
  });
});
