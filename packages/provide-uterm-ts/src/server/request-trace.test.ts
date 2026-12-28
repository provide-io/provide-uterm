//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getContext, setConsentLevel } from "@provide-io/telemetry";
import { expect, it, vi } from "vitest";
import { requestScope, traceFields } from "../telemetry/request.ts";
import { loadSpec } from "../testing/golden.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { ADMIN, serve } from "../testing/served.ts";

const cases = loadSpec<{ headers: string[]; accepted: boolean }[]>("telemetry_trace.json");
const { marker, error_detail } = loadSpec<{ marker: string; error_detail: string }>("hosted_diagnostics.json");
const unknownRoute = new URL(`http://${marker}.invalid/private-value`);

it("correlates overlapping requests with a route template and keeps private input out of logs", async () => {
  const lines = sdkLogs();
  const { app } = serve();
  const one = async (method: string, path: string, parents: string[]) => {
    const headers = new Headers({
      "x-request-id": marker,
      baggage: "user=private-value",
      tracestate: "acme=private-value",
    });
    for (const value of parents) headers.append("traceparent", value);
    const url = new URL(path, unknownRoute);
    url.searchParams.set("token", "private-value");
    const response = await app.handle(new Request(url, { method, headers }));
    expect(response.headers.get("x-request-id")).toBe(marker);
  };
  const valid = cases[0]?.headers ?? [];
  await Promise.all([
    one("POST", "/api/sessions/private-value/viewers/revoke", valid),
    one("GET", "/api/sessions", []),
    one("GET", "/healthz", [...valid, ...valid]),
  ]);
  const requests = lines.filter(({ message }) => message === "http_request");
  expect(requests).toHaveLength(3);
  const template = "/api/sessions/{session_id}/viewers/revoke";
  expect(requests.map((line) => line.route).sort()).toEqual(["/api/sessions", template, "/healthz"]);
  for (const line of requests) {
    expect(line.path).toBe(line.route);
    expect(line).not.toHaveProperty("request_id");
    if (line.route === template) {
      expect(line).toMatchObject({ trace_id: "4b".repeat(16), parent_span_id: "c7".repeat(8), trace_flags: "00" });
    } else {
      expect(line).not.toHaveProperty("trace_id");
    }
  }
  expect(JSON.stringify(requests)).not.toContain("private-value");
  expect(JSON.stringify(requests)).not.toContain(marker);
  expect(getContext()).not.toHaveProperty("trace_id");
});

it("omits caller request IDs and exception detail from failed request logs", async () => {
  const lines = sdkLogs();
  const { app, registry } = serve();
  const failure = new Error(error_detail);
  vi.spyOn(registry, "definitions").mockImplementation(() => {
    throw failure;
  });
  const headers = { ...ADMIN, "x-request-id": marker };
  const request = new Request(new URL("/api/sessions", unknownRoute), { headers });
  await expect(app.handle(request)).rejects.toBe(failure);
  const records = lines.filter(({ message }) => message === "http_request_failed");
  expect(records).toMatchObject([{ method: "GET", route: "/api/sessions", path: "/api/sessions" }]);
  expect(records[0]).not.toHaveProperty("request_id");
  expect(JSON.stringify(records)).not.toContain(marker);
  expect(JSON.stringify(records)).not.toContain(error_detail);
});

it("keeps unknown path segments out of diagnostics", async () => {
  const lines = sdkLogs();
  const { app } = serve();
  await app.handle(new Request(unknownRoute));
  expect(lines.find(({ message }) => message === "http_request")).toMatchObject({
    route: "unmatched",
    path: "unmatched",
    status: 404,
  });
  expect(JSON.stringify(lines)).not.toContain("private-value");
});

it("reports extension methods as OTHER without changing the server response", async () => {
  const lines = sdkLogs();
  const { app } = serve();
  const response = await app.handle(new Request(new URL("/healthz", unknownRoute), { method: marker }));
  expect(response.status).toBe(405);
  expect(response.headers.get("allow")).toBe("GET");
  const records = lines.filter(({ message }) => message === "http_request");
  expect(records).toMatchObject([{ method: "OTHER", route: "unmatched", path: "unmatched", status: 405 }]);
  expect(JSON.stringify(records)).not.toContain(marker);
});

it("checks all shared traceparent cases", () => {
  expect(cases).toHaveLength(25);
  for (const { headers, accepted } of cases) {
    const [, trace_id, parent_span_id, trace_flags] = (headers[0] ?? "").split("-");
    expect(traceFields(headers)).toEqual(accepted ? { trace_id, parent_span_id, trace_flags } : {});
  }
});

it("leaves no context after rejection, or when consent excludes context", async () => {
  const headers = new Headers({ traceparent: cases[0]?.headers[0] as string });
  await expect(
    requestScope(headers, "/route", async () => {
      await Promise.resolve();
      expect(getContext().route).toBe("/route");
      throw new Error("failure");
    }),
  ).rejects.toThrow("failure");
  expect(getContext()).not.toHaveProperty("route");
  setConsentLevel("NONE");
  try {
    requestScope(headers, "/route", () => expect(getContext()).not.toHaveProperty("route"));
  } finally {
    setConsentLevel("FULL");
  }
});
