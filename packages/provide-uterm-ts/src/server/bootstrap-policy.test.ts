//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The input policy a configuration names, and the settings a server will not start with. */

import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";
import type { InputPolicyContext, InputPolicyGate } from "./input-policy.ts";

const CONTEXT: InputPolicyContext = {
  workerId: "one",
  clientId: "a",
  tenantId: null,
  sessionTenantId: null,
  role: "admin",
  action: "input",
  metadata: {},
};

let engine: Server;
let port: number;
const requests: IncomingMessage[] = [];
beforeAll(async () => {
  engine = createServer((request, response) => {
    requests.push(request);
    if (request.url === "/output") {
      response.end('{"rules":[{"pattern":"sample","replacement":"X"}]}');
      return;
    }
    if (request.url !== "/silent") {
      response.end('{"action": "allow"}');
    }
  });
  engine.on("connect", (request, socket) => {
    requests.push(request);
    socket.end("HTTP/1.1 502 no\r\n\r\n");
  });
  await new Promise<void>((resolve) => engine.listen(0, "127.0.0.1", resolve));
  port = (engine.address() as AddressInfo).port;
});
afterAll(() => {
  engine.closeAllConnections();
  engine.close();
});
beforeEach(() => {
  requests.length = 0;
});

const policyOf = (document: Record<string, unknown>, inputPolicy?: InputPolicyGate) =>
  bootstrapServer({ document: { auth: JWT_AUTH, ...document }, now: () => 1_700_000_000, inputPolicy }).hub.inputPolicy;
const ask = async (document: Record<string, unknown>) =>
  (await policyOf(document)?.interceptInput("ls", CONTEXT))?.action;

it("asks independently for output rules and falls back on unsigned answers when a key is configured", async () => {
  const shown = async (settings: Record<string, unknown>) => {
    const { hub } = bootstrapServer({ document: { auth: JWT_AUTH, governance: settings } });
    return (await hub.textsFor("w1", ["pwd=sample"], { principal: { roles: new Set(["viewer"]) } }))[0];
  };
  const webhook = { output_policy: "webhook", output_policy_webhook_url: `http://127.0.0.1:${port}/output` };
  expect(await shown({})).toBe("pwd=sample");
  expect(await shown({ output_policy: "default" })).toBe("[PASSWORD_REDACTED]");
  expect(await shown(webhook)).toBe("pwd=X");
  expect(await shown({ ...webhook, output_policy_webhook_secret: crypto.randomUUID() })).toBe("[PASSWORD_REDACTED]");
  expect(requests.map(({ url }) => url)).toEqual(["/output", "/output"]);
});

describe("the input policy of a server", () => {
  it("is nobody when the configuration names none", () => {
    expect(policyOf({})).toBeUndefined();
    expect(policyOf({ governance: { policy_webhook_url: "" } })).toBeUndefined();
  });

  it("is the engine the configuration names", async () => {
    expect(await ask({ governance: { policy_webhook_url: `http://127.0.0.1:${port}/policy` } })).toBe("allow");
    expect(requests.map(({ url }) => url)).toEqual(["/policy"]);
  });

  it("is asked with the secret, and only then has to prove itself", async () => {
    const governance = { policy_webhook_url: `http://127.0.0.1:${port}/`, policy_webhook_secret: "s" }; // pragma: allowlist secret
    expect(await ask({ governance })).toBe("deny");
    expect(requests[0]?.headers["x-uterm-timestamp"]).toBe("1700000000");
  });

  it("is waited for as long as the configuration says", async () => {
    // Text, as an environment writes it.
    const governance = { policy_webhook_url: `http://127.0.0.1:${port}/silent`, policy_webhook_timeout_s: "0.05" };
    const began = performance.now();
    expect(await ask({ governance })).toBe("deny");
    expect(performance.now() - began).toBeLessThan(1500);
  });

  it("is asked through the egress proxy", async () => {
    const document = {
      governance: { policy_webhook_url: "https://policy.example/" },
      security: { egress_proxy_url: `http://127.0.0.1:${port}` },
    };
    expect(await ask(document)).toBe("deny");
    expect(requests.map(({ method, url }) => [method, url])).toEqual([["CONNECT", "policy.example:443"]]);
  });

  it("is an embedder's own when there is one", () => {
    const own: InputPolicyGate = { interceptInput: async () => ({ action: "allow", timeoutS: 60 }) };
    expect(policyOf({ governance: { policy_webhook_url: "https://policy.example/" } }, own)).toBe(own);
  });
});

describe("a setting that cannot be acted on", () => {
  it.each([
    [
      { security: { egress_proxy_url: "socks5://ops:hunter2@proxy.example:1080" } }, // pragma: allowlist secret
      "security.egress_proxy_url: Value error, security.egress_proxy_url must use http or https",
    ],
    [
      { governance: { policy_webhook_url: "http://policy.example/" } },
      "governance: Value error, governance.policy_webhook_url must use https:// " +
        "(cleartext http:// is only allowed for loopback hosts)",
    ],
  ])("stops the server: %j", (document, message) => {
    const inputPolicy: InputPolicyGate = { interceptInput: async () => ({ action: "deny", timeoutS: 60 }) };
    for (const options of [{}, { inputPolicy }]) {
      const start = () => bootstrapServer({ document: { auth: JWT_AUTH, ...document }, ...options });
      expect(start).toThrow(new ServerBootstrapError(message));
      expect(start).toThrow(ServerBootstrapError);
    }
  });
});
