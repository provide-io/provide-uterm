//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a log, an error or a listing may say of a configured URL. */

import { describe, expect, it } from "vitest";
import { WebSocketSessionConnector } from "../connectors/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { assertWebhookTargetAllowed, displayUrl, endpointUrl, quoteNoCredentials } from "./index.ts";

const rows = loadGolden<{ shown_urls: { url: string; shown: string }[] }>("security_requests_golden.json").shown_urls;

const SECRET = "hunter2"; // pragma: allowlist secret

describe("a configured URL", () => {
  it("has every row", () => {
    expect(rows).toHaveLength(21);
  });

  it.each(rows)("$url is shown as $shown", ({ url, shown }) => {
    expect(displayUrl(url)).toBe(shown);
    expect(shown).not.toContain(SECRET);
  });

  /** The same URL, at a host no webhook may go to. */
  const refused = (url: string) => url.replace("example.com", "unknown.invalid").replace("[::1]", "[fd00:ec2::254]");

  it.each(rows)("$url is not quoted by the webhook guard", async ({ url, shown }) => {
    const refusal = assertWebhookTargetAllowed(refused(url), { resolve: async () => [] }).catch(
      (error: Error) => error.message,
    );
    expect(await refusal).toMatch(/^webhook target '.*' (?:has no host|could not be resolved|resolves to)/);
    expect(await refusal).toContain(`'${refused(shown)}'`);
  });

  // Each as the reference shows it.
  it.each([
    ["  HTTPS://user:hunter2@Example.com/Hook ", "https://***@Example.com/Hook "], // pragma: allowlist secret
    ["ht\ttps://user:hun\nter2@example.com\r/hook", "https://***@example.com/hook"], // pragma: allowlist secret
    ["https://example.com", "https://example.com"],
    ["https://example.com:/hook", "https://example.com:/hook"],
    ["https://example.com:0/hook", "https://example.com:0/hook"],
    ["https://example.com:65535/hook", "https://example.com:65535/hook"],
    ["https://example.com:65536/hook", "***"],
    ["https://example.com:\u0661/hook", "***"],
    ["https://:hunter2/2@example.com/hook", "***"], // pragma: allowlist secret
    ["https://:9/hook", "https://:9/hook"],
    ["https://user:hunter2@[example.com]/hook", "***"], // pragma: allowlist secret
    ["https://user:hunter2@exam\u2100ple.com/hook", "***"], // pragma: allowlist secret
    ["https://user:hunter2@b\u00fccher.example/hook", "https://***@b\u00fccher.example/hook"], // pragma: allowlist secret
    ["https://user:hunter2@\uff45xample.com/hook", "https://***@\uff45xample.com/hook"], // pragma: allowlist secret
    ["https://example.com/hook?", "https://example.com/hook"],
    ["https://example.com/hook#", "https://example.com/hook"],
    ["https://example.com/a?b?c#d#e\nf", "https://example.com/a?***#***"],
    ["//user:hunter2@example.com/hook", "//***@example.com/hook"], // pragma: allowlist secret
    ["1http://user:hunter2@example.com/hook?a", "***"], // pragma: allowlist secret
    ["1http://example.com/hook?a", "1http://example.com/hook?***"],
    ["https://example.com/a?b=@c", "***"],
    ["https://example.com/a#@", "***"],
    ["not a url", "not a url"],
    ["", ""],
  ])("%j is shown as %j", (url, shown) => {
    expect(displayUrl(url)).toBe(shown);
  });
});

describe("a URL named by its endpoint", () => {
  it.each(rows)("$url leaves out what $shown masks", ({ url, shown }) => {
    const bare = shown === "***" ? shown : shown.replace("***@", "").replace("?***", "").replace("#***", "");
    expect(endpointUrl(url)).toBe(bare);
  });
});

describe("a text that quotes a URL", () => {
  it.each(rows)("$url is quoted as $shown", ({ url, shown }) => {
    expect(quoteNoCredentials(`cannot fetch ${url}`)).toBe(`cannot fetch ${shown}`);
  });

  it("is masked from the URL on when that cannot be told from what follows", () => {
    // pragma: allowlist nextline secret
    expect(quoteNoCredentials("Failed to parse URL from http://us er:hunter2@h/x")).toBe(
      "Failed to parse URL from ***",
    );
  });

  it.each(["connect ECONNREFUSED 127.0.0.1:9", "", "a://b and c://d"])("keeps %j", (text) => {
    expect(quoteNoCredentials(text)).toBe(text);
  });
});

describe("what is dialled", () => {
  // pragma: allowlist nextline secret
  it.each(["wss://user:hunter2@[::1/s", "wss://user:hunter2@[example]/s"])(
    "is not %j, and no refusal says so",
    (url) => {
      const connect = () => Promise.reject(new Error("dialled"));
      expect(() => new WebSocketSessionConnector("one", "One", { url }, { connect })).toThrow(
        new Error("websocket connector_config.url is not a valid URL"),
      );
    },
  );
});
