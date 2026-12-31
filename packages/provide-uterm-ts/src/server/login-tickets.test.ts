//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { BAD_TOKEN } from "../conformance/transport.ts";
import { bootstrapServer } from "./bootstrap.ts";
import {
  DEFAULT_MAX_TICKETS,
  DEFAULT_TICKET_TTL_S,
  exchangeLoginTicketResponse,
  isAppTicketExchangePath,
  isLoopbackPeer,
  isLoopbackRequest,
  LoginTicketStore,
  mountPrefix,
} from "./login-tickets.ts";
import { serveApp } from "./node-http.ts";

describe("LoginTicketStore", () => {
  it("validates constructor bounds", () => {
    expect(() => new LoginTicketStore({ ttlSeconds: 0 })).toThrow("ttlSeconds must be positive");
    expect(() => new LoginTicketStore({ ttlSeconds: -5 })).toThrow("ttlSeconds must be positive");
    expect(() => new LoginTicketStore({ ttlSeconds: Number.NaN })).toThrow("ttlSeconds must be positive");
    expect(() => new LoginTicketStore({ maxEntries: 0 })).toThrow("maxEntries must be >= 1");
    expect(() => new LoginTicketStore({ maxEntries: 1.5 })).toThrow("maxEntries must be >= 1");
  });

  it("issues base64url tickets and consumes them once in constant time", () => {
    const now = 1000;
    const store = new LoginTicketStore({ clock: () => now });
    expect(store.ttlSeconds).toBe(DEFAULT_TICKET_TTL_S);
    expect(DEFAULT_MAX_TICKETS).toBe(256);

    expect(() => store.issue("   ")).toThrow("token must be non-empty");

    const ticket = store.issue("  my-jwt-token  ");
    expect(ticket).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(store.size).toBe(1);

    // Wrong / empty candidates do not consume the stored ticket.
    expect(store.consume("")).toBeUndefined();
    expect(store.consume(null)).toBeUndefined();
    expect(store.consume(undefined)).toBeUndefined();
    expect(store.consume("short")).toBeUndefined();
    expect(store.consume("a".repeat(ticket.length))).toBeUndefined();
    expect(store.size).toBe(1);

    // First consume succeeds; second consume fails (single-use).
    expect(store.consume(ticket)).toBe("my-jwt-token");
    expect(store.size).toBe(0);
    expect(store.consume(ticket)).toBeUndefined();
  });

  it("expires tickets after ttlSeconds", () => {
    let now = 100;
    const store = new LoginTicketStore({ ttlSeconds: 10, clock: () => now });
    const ticket = store.issue("tok");
    now = 109.9;
    expect(store.size).toBe(1);
    now = 110;
    expect(store.size).toBe(0);
    expect(store.consume(ticket)).toBeUndefined();
  });

  it("evicts oldest tickets when maxEntries is reached", () => {
    const store = new LoginTicketStore({ maxEntries: 2, clock: () => 100 });
    const first = store.issue("t1");
    const second = store.issue("t2");
    const third = store.issue("t3");
    expect(store.size).toBe(2);
    expect(store.consume(first)).toBeUndefined();
    expect(store.consume(second)).toBe("t2");
    expect(store.consume(third)).toBe("t3");
  });

  it("works with the default monotonic clock", () => {
    const store = new LoginTicketStore();
    const ticket = store.issue("tok");
    expect(store.consume(ticket)).toBe("tok");
  });
});

describe("loopback peer and request checks", () => {
  it("accepts loopback IPv4, IPv6, IPv4-mapped IPv6, and localhost", () => {
    for (const host of [
      "127.0.0.1",
      "127.0.0.2",
      "127.255.255.254",
      "::1",
      "[::1]",
      "0:0:0:0:0:0:0:1",
      "::ffff:127.0.0.1",
      "::ffff:127.42.1.9",
      "::ffff:7f00:0001",
      "localhost",
      "LOCALHOST",
    ]) {
      expect(isLoopbackPeer(host), host).toBe(true);
    }
  });

  it("rejects non-loopback and malformed hosts", () => {
    for (const host of [
      "",
      null,
      undefined,
      "10.0.0.1",
      "192.168.1.1",
      "127.0.0.256",
      "127.0.0",
      "127.01.0.1",
      "::2",
      "fe80::1",
      "::ffff:10.0.0.1",
      "::ffff:999.0.0.1",
      "1::2::3",
      "1:2:3:4:5:6:7:8:9",
      "1:2:3:4:5:6:7:zzzz",
      "zzzz::1",
      "1::zzzz",
      "1:2:3:4:5:6:7",
      "1:2:3:4:5:6:7::8",
      "example.com",
    ]) {
      expect(isLoopbackPeer(host), String(host)).toBe(false);
    }
  });

  it("rejects requests with X-Forwarded-For or Forwarded headers", () => {
    const plain = new Request("http://127.0.0.1:8780/auth/ticket");
    expect(isLoopbackRequest(plain, "127.0.0.1")).toBe(true);
    expect(isLoopbackRequest(plain, "10.0.0.5")).toBe(false);
    expect(isLoopbackRequest(plain, undefined)).toBe(false);

    const xff = new Request("http://127.0.0.1:8780/auth/ticket", {
      headers: { "X-Forwarded-For": "127.0.0.1" },
    });
    expect(isLoopbackRequest(xff, "127.0.0.1")).toBe(false);

    const forwarded = new Request("http://127.0.0.1:8780/auth/ticket", {
      headers: { Forwarded: "for=127.0.0.1" },
    });
    expect(isLoopbackRequest(forwarded, "127.0.0.1")).toBe(false);
  });

  it("normalises mount prefixes and app ticket paths", () => {
    expect(mountPrefix("/app")).toBe("/app");
    expect(mountPrefix("/")).toBe("");
    expect(isAppTicketExchangePath("/app", "/app")).toBe(true);
    expect(isAppTicketExchangePath("/app/", "/app")).toBe(true);
    expect(isAppTicketExchangePath("/other", "/app")).toBe(false);
    expect(isAppTicketExchangePath("/", "/")).toBe(true);

    const store = new LoginTicketStore();
    const ticket = store.issue("tok-default-cookie");
    const res = exchangeLoginTicketResponse(new Request(`http://127.0.0.1:8780/auth/ticket?ticket=${ticket}`), ticket, {
      store,
      clientAddress: "127.0.0.1",
    });
    expect(res.status).toBe(303);
    expect(res.headers.get("set-cookie")).toBe("uterm_token=tok-default-cookie; HttpOnly; SameSite=Strict; Path=/");
  });
});

describe("ServerApp login ticket routes", () => {
  it("mints via POST /auth/ticket and exchanges via GET /app/?ticket= and GET /auth/ticket?ticket=", async () => {
    let now = 1_700_000_000;
    const { app, token } = bootstrapServer({ now: () => now });

    // POST /auth/ticket succeeds on loopback with valid bearer token.
    const mintRes = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      }),
      "127.0.0.1",
    );
    expect(mintRes.status).toBe(200);
    const minted = (await mintRes.json()) as { ticket: string; url: string; expires_in: number };
    expect(minted.ticket).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(minted.url).toBe(`/app/?ticket=${minted.ticket}`);
    expect(minted.expires_in).toBe(120);

    // Exchange via GET /app/?ticket=<t> returns 303 + HttpOnly SameSite=Strict cookie.
    const exchangeRes = await app.handle(new Request(`http://127.0.0.1:8780${minted.url}`), "127.0.0.1");
    expect(exchangeRes.status).toBe(303);
    expect(exchangeRes.headers.get("location")).toBe("/app/");
    expect(exchangeRes.headers.get("set-cookie")).toBe(`uterm_token=${token}; HttpOnly; SameSite=Strict; Path=/`);

    // Reusing the same ticket is refused with 401.
    const reuseRes = await app.handle(new Request(`http://127.0.0.1:8780${minted.url}`), "127.0.0.1");
    expect(reuseRes.status).toBe(401);
    expect(await reuseRes.json()).toEqual({ detail: "invalid or expired ticket" });

    // Exchange via GET /auth/ticket?ticket=<t> over https sets Secure attribute.
    const ticket2 = app.loginTickets?.issue(token) ?? "";
    const httpsRes = await app.handle(new Request(`https://127.0.0.1:8780/auth/ticket?ticket=${ticket2}`), "::1");
    expect(httpsRes.status).toBe(303);
    expect(httpsRes.headers.get("set-cookie")).toBe(`uterm_token=${token}; HttpOnly; SameSite=Strict; Path=/; Secure`);

    // Expired ticket returns 401.
    const ticket3 = app.loginTickets?.issue(token) ?? "";
    now += 121;
    const expiredRes = await app.handle(
      new Request(`http://127.0.0.1:8780/auth/ticket?ticket=${ticket3}`),
      "127.0.0.1",
    );
    expect(expiredRes.status).toBe(401);
  });

  it("enforces loopback, forwarding headers, auth, and HTTP methods", async () => {
    const { app, token } = bootstrapServer();
    const ticket = app.loginTickets?.issue(token) ?? "";

    // Non-loopback POST -> 403
    const remotePost = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      }),
      "203.0.113.10",
    );
    expect(remotePost.status).toBe(403);
    expect(await remotePost.json()).toEqual({ detail: "forbidden" });

    // Forwarded GET -> 403
    const forwardedGet = await app.handle(
      new Request(`http://127.0.0.1:8780/app/?ticket=${ticket}`, {
        headers: { "X-Forwarded-For": "10.0.0.1" },
      }),
      "127.0.0.1",
    );
    expect(forwardedGet.status).toBe(403);

    // Missing bearer token on POST -> 401
    const noAuthPost = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", { method: "POST" }),
      "127.0.0.1",
    );
    expect(noAuthPost.status).toBe(401);
    expect(await noAuthPost.json()).toEqual({ detail: "authentication required" });

    // Forged bearer token on POST -> 401
    const badAuthPost = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", {
        method: "POST",
        headers: { Authorization: `Bearer ${BAD_TOKEN}` },
      }),
      "127.0.0.1",
    );
    expect(badAuthPost.status).toBe(401);

    // Missing ticket query param on GET /auth/ticket -> 401
    const missingTicket = await app.handle(new Request("http://127.0.0.1:8780/auth/ticket"), "127.0.0.1");
    expect(missingTicket.status).toBe(401);

    // Unsupported method on /auth/ticket -> 405
    const deleteRes = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", { method: "DELETE" }),
      "127.0.0.1",
    );
    expect(deleteRes.status).toBe(405);
    expect(deleteRes.headers.get("allow")).toBe("GET, POST");
  });

  it("supports root app_path '/' and custom cookie name", async () => {
    const bootstrapped = bootstrapServer({
      document: { ui: { app_path: "/" }, auth: { token_cookie: "custom_cookie" } },
    });
    const { app } = bootstrapped;

    const mintRes = await app.handle(
      new Request("http://127.0.0.1:8780/auth/ticket", {
        method: "POST",
        headers: { Authorization: `Bearer ${bootstrapped.token}` },
      }),
      "127.0.0.1",
    );
    expect(mintRes.status).toBe(200);
    const { url } = (await mintRes.json()) as { url: string };
    expect(url.startsWith("/?ticket=")).toBe(true);

    const exchangeRes = await app.handle(new Request(`http://127.0.0.1:8780${url}`), "127.0.0.1");
    expect(exchangeRes.status).toBe(303);
    expect(exchangeRes.headers.get("location")).toBe("/");
    expect(exchangeRes.headers.get("set-cookie")).toBe(
      `custom_cookie=${bootstrapped.token}; HttpOnly; SameSite=Strict; Path=/`,
    );
  });

  it("works end-to-end over a real loopback HTTP socket", async () => {
    const { app, token } = bootstrapServer();
    const running = await serveApp(app, { host: "127.0.0.1", port: 0 });
    try {
      const mint = await fetch(`${running.baseUrl}/auth/ticket`, {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      expect(mint.status).toBe(200);
      const { url } = (await mint.json()) as { url: string };

      const exchange = await fetch(`${running.baseUrl}${url}`, { redirect: "manual" });
      expect(exchange.status).toBe(303);
      expect(exchange.headers.get("location")).toBe("/app/");
      expect(exchange.headers.get("set-cookie")).toContain(`uterm_token=${token}`);
    } finally {
      await running.close();
    }
  });
});
