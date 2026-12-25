//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import {
  defaultConfig,
  isCrossSite,
  isStateChanging,
  isUpgrade,
  jsonResponse,
  notFound,
  withSecurityHeaders,
} from "./index.ts";

const HOST = "https://uterm.example.test";

/** What a browser is told by a deployment that set nothing. */
const STRICT = {
  "content-security-policy":
    "default-src 'self'; script-src 'self' cdn.jsdelivr.net; " +
    "style-src 'self' 'unsafe-inline' cdn.jsdelivr.net fonts.googleapis.com; font-src fonts.gstatic.com; " +
    "connect-src 'self' ws: wss:; img-src 'self' data:",
  "permissions-policy": "camera=(), microphone=(), geolocation=()",
  "referrer-policy": "strict-origin-when-cross-origin",
  "strict-transport-security": "max-age=63072000; includeSubDomains",
  "x-content-type-options": "nosniff",
  "x-frame-options": "DENY",
};

const request = (headers: Record<string, string>, path = "/x"): Request => new Request(`${HOST}${path}`, { headers });

describe("a JSON answer", () => {
  it("is JSON, with its status and headers", async () => {
    const response = jsonResponse({ error: "method not allowed" }, 405, { Allow: "GET, POST" });
    expect(response.status).toBe(405);
    expect(response.headers.get("allow")).toBe("GET, POST");
    expect(response.headers.get("content-type")).toBe("application/json");
    expect(await response.json()).toEqual({ error: "method not allowed" });
    expect(jsonResponse([]).status).toBe(200);
  });

  it("names the path that is not there", async () => {
    const response = notFound("/nowhere");
    expect(response.status).toBe(404);
    expect(await response.json()).toEqual({ error: "not_found", path: "/nowhere" });
  });
});

describe("the security headers", () => {
  const sent = (config: Partial<ReturnType<typeof defaultConfig>>): Record<string, string> => {
    const response = withSecurityHeaders(new Response("x"), { ...defaultConfig(), ...config });
    const { "content-type": _type, ...headers } = Object.fromEntries(response.headers);
    return headers;
  };

  it("are the strict set unless told otherwise", () => {
    expect(sent({})).toEqual(STRICT);
  });

  it("are one in development", () => {
    expect(sent({ security_mode: "dev" })).toEqual({ "x-content-type-options": "nosniff" });
  });

  it.each([
    ["security_csp", "content-security-policy"],
    ["security_hsts", "strict-transport-security"],
    ["security_x_frame_options", "x-frame-options"],
    ["security_x_content_type_options", "x-content-type-options"],
    ["security_referrer_policy", "referrer-policy"],
    ["security_permissions_policy", "permissions-policy"],
  ])("%s replaces its header, and an empty one leaves it out", (field, header) => {
    expect(sent({ [field]: "own" })).toEqual({ ...STRICT, [header]: "own" });
    const { [header as keyof typeof STRICT]: _dropped, ...rest } = STRICT;
    expect(sent({ [field]: "" })).toEqual(rest);
  });

  it("go on an answer whose own headers cannot be changed", async () => {
    // Which is what a Durable Object's answer is.
    const sealed = new Proxy(new Response("body", { status: 201, headers: { "x-own": "1" } }), {
      get: (target, name) => {
        if (name === "headers") {
          const headers = new Headers(target.headers);
          headers.set = () => {
            throw new TypeError("Can't modify immutable headers.");
          };
          return headers;
        }
        const value = Reflect.get(target, name);
        return typeof value === "function" ? value.bind(target) : value;
      },
    });
    const response = withSecurityHeaders(sealed, defaultConfig());
    expect(response.status).toBe(201);
    expect(response.headers.get("x-own")).toBe("1");
    expect(response.headers.get("x-frame-options")).toBe("DENY");
    expect(await response.text()).toBe("body");
  });
});

describe("a request from another site", () => {
  it.each([
    ["nothing says so", {}, false],
    ["the browser says another", { "Sec-Fetch-Site": "cross-site" }, true],
    ["the origin is no origin, though it names the host", { Origin: HOST.replace("https:", "") }, true],
    ["the browser says another, in capitals", { "Sec-Fetch-Site": "Cross-Site" }, true],
    ["the browser says the same", { "Sec-Fetch-Site": "same-origin" }, false],
    ["the browser says a sibling", { "Sec-Fetch-Site": "same-site" }, false],
    ["the browser says the same and the origin differs", { "Sec-Fetch-Site": "none", Origin: "https://e.test" }, false],
    ["the origin is this one", { Origin: HOST }, false],
    ["the origin is another", { Origin: "https://evil.example.test" }, true],
    ["the origin is this one at another port", { Origin: `${HOST}:8443` }, true],
    ["the origin is nobody", { Origin: "null" }, true],
    ["the origin is not one", { Origin: "nonsense" }, true],
  ])("%s", (_name, headers, expected) => {
    expect(isCrossSite(request(headers as Record<string, string>))).toBe(expected);
  });
});

describe("what a request asks for", () => {
  it("is an upgrade when it says so", () => {
    expect(isUpgrade(new Headers({ Upgrade: "WebSocket" }))).toBe(true);
    expect(isUpgrade(new Headers({ Upgrade: "h2c" }))).toBe(false);
    expect(isUpgrade(new Headers())).toBe(false);
  });

  it("changes something, by its method", () => {
    expect(["POST", "PUT", "PATCH", "DELETE", "delete"].map(isStateChanging)).toEqual([true, true, true, true, true]);
    expect(["GET", "HEAD", "OPTIONS"].map(isStateChanging)).toEqual([false, false, false]);
  });
});
