//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server counts and says about itself, and how it logs requests. */

import { describe, expect, it, vi } from "vitest";
import { deepMerge } from "../serverconfig/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { WORKER_TOKEN } from "../testing/socket-harness.ts";
import { createServerApp } from "./app.ts";
import { INITIAL_METRICS, prometheusText } from "./operations.ts";
import { SessionRegistry } from "./session-registry.ts";

const BASE = "http://127.0.0.1";
const get = (path: string, headers: Record<string, string> = {}) => new Request(`${BASE}${path}`, { headers });

describe("the counters", () => {
  it("are all there from the start, as JSON and for Prometheus", async () => {
    const server = serve();
    expect([...server.metrics]).toEqual(INITIAL_METRICS.map((name) => [name, 0]));
    const { status, body } = await ask(server, "GET", "/api/metrics", undefined, VIEWER);
    expect([status, body]).toEqual([200, { metrics: { ...Object.fromEntries(server.metrics) } }]);
    expect(Object.keys(body.metrics)).toEqual(INITIAL_METRICS);
    const text = await server.app.handle(get("/api/metrics/prometheus", VIEWER));
    expect(text.headers.get("content-type")).toBe("text/plain; version=0.0.4; charset=utf-8");
    expect(await text.text()).toMatch(/^# TYPE auth_failures_http_total counter\nauth_failures_http_total 0\n# TYPE/);
  });

  it("are sorted, a line of its type before each", () => {
    const metrics = new Map([
      ["b_total", 2],
      ["a_total", 1],
    ]);
    expect(prometheusText(metrics)).toBe("# TYPE a_total counter\na_total 1\n# TYPE b_total counter\nb_total 2\n");
    expect(prometheusText(new Map())).toBe("");
  });

  it("count the requests, by what became of them", async () => {
    const { app, metrics, registry } = serve();
    await app.handle(get("/healthz"));
    await app.handle(get("/api/sessions"));
    await app.handle(get("/nowhere", ADMIN));
    app.ready = false;
    await app.handle(get("/readyz"));
    vi.spyOn(registry, "definitions").mockImplementation(() => {
      throw new Error("fault");
    });
    await expect(app.handle(get("/api/sessions", ADMIN))).rejects.toThrow("fault");
    const counted = Object.fromEntries([...metrics].filter(([, value]) => value > 0));
    expect(counted).toEqual({
      http_requests_total: 5,
      http_requests_4xx_total: 2,
      http_requests_5xx_total: 1,
      http_requests_error_total: 1,
      auth_failures_http_total: 1,
    });
  });
});

describe("a request in the log", () => {
  it.each([
    ["trace-1/a", true],
    ["!~", true],
    ["x".repeat(128), true],
    ["x".repeat(129), false],
    ["two words", false],
    ["\u00e9t\u00e9", false],
    ["", false],
  ])("goes by the name %j if that can be one", async (name, isTaken) => {
    const { logger, events } = recording();
    const { app } = serve([], {}, { logger });
    const answer = await app.handle(get("/api/sessions?token=hunter2", { "x-request-id": name }));
    const given = answer.headers.get("x-request-id") as string;
    expect(given === name).toBe(isTaken);
    expect(isTaken || /^[0-9a-f-]{36}$/.test(given)).toBe(true);
    expect(events("http_request")).toEqual([
      { request_id: given, method: "GET", path: "/api/sessions", status: 401, duration_ms: expect.any(Number) },
    ]);
  });

  it("that fails omits exception details from diagnostics", async () => {
    const { logger, events } = recording();
    const { app, registry } = serve([], {}, { logger });
    const error = new Error("private-value");
    vi.spyOn(registry, "definitions").mockImplementation(() => {
      throw error;
    });
    await expect(app.handle(get("/api/sessions", ADMIN))).rejects.toThrow(error);
    expect(events("http_request_failed")).toMatchObject([{ method: "GET", path: "/api/sessions" }]);
    expect(events("http_request_failed")[0]).not.toHaveProperty("error");
    expect(events("http_request")).toEqual([]);
  });
});

const { postures: POSTURES } = loadGolden<{
  postures: { name: string; overrides: Record<string, unknown>; result: Record<string, unknown> }[];
}>("posture_golden.json");
/** Some that a server starts with. All of them are in the test of the report itself. */
const STARTED = POSTURES.filter(({ name }) =>
  ["the defaults", "nothing relaxed, on loopback", "ad-hoc observers", "header auth acknowledged"].includes(name),
);

describe("the security posture", () => {
  it.each(STARTED)("is what the reference says it is: $name", async ({ overrides, result }) => {
    const document = Object.entries(overrides).reduce<Record<string, unknown>>((whole, [path, value]) => {
      const [section, key] = path.split("__") as [string, string];
      return deepMerge(whole, { [section]: { [key]: value } });
    }, {});
    const { logger, events } = recording();
    const auth: Record<string, unknown> = { worker_bearer_token: WORKER_TOKEN, ...(document.auth as object) };
    const isJwt = auth.mode === "jwt";
    const server = serve([], { ...document, auth: isJwt ? { ...JWT_AUTH, ...auth } : auth }, { logger });
    const headers =
      auth.mode === "header"
        ? { "X-Uterm-Principal": "root", "X-Uterm-Role": "admin" }
        : isJwt
          ? ADMIN
          : { Authorization: `Bearer ${server.token}` };
    expect((await ask(server, "GET", "/api/security-posture", undefined, headers)).body).toEqual(result);
    const { environment, bind_host, auth_mode, dev_opt_outs, secure } = result;
    expect(events("security_posture")).toEqual([{ environment, bind_host, auth_mode, dev_opt_outs, secure }]);
  });

  it("is told in full to those who operate the server alone", async () => {
    const server = serve();
    const asked = async (headers: Record<string, string>) =>
      (await ask(server, "GET", "/api/security-posture", undefined, headers)).body;
    expect(await asked(VIEWER)).toEqual({ environment: "production", secure: true });
    expect(await asked(OPERATOR)).toHaveProperty("dev_opt_outs");
    expect(await asked(ADMIN)).toEqual(await asked(OPERATOR));
  });

  it("goes by the configuration of an application that was put together by hand", async () => {
    const { hub, runtimes } = serve();
    const registry = new SessionRegistry([], false);
    const app = createServerApp({
      registry,
      hub,
      auth: JWT_AUTH as never,
      sessions: { onCreated: [], onChanged: [], onRemoved: [] } as never,
      recordings: runtimes,
      version: "0",
      startupTime: 0,
      now: () => 1_700_000_000,
    });
    const posture = await (await app.handle(get("/api/security-posture", ADMIN))).json();
    expect(posture.auth_mode).toBe("dev_token");
    const { metrics } = await (await app.handle(get("/api/metrics", ADMIN))).json();
    expect(metrics).toEqual({});
  });
});
