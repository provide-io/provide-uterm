//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getContext, setConsentLevel } from "@provide-io/telemetry";
import { expect, it } from "vitest";
import { requestScope, traceFields } from "../telemetry/request.ts";
import { loadSpec } from "../testing/golden.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { serve } from "../testing/served.ts";

const cases = loadSpec<{ headers: string[]; accepted: boolean }[]>("telemetry_trace.json");

it("correlates overlapping requests with a route template and keeps private input out of logs", async () => {
  const lines = sdkLogs();
  const { app } = serve();
  const one = async (id: string, parents: string[]) => {
    const headers = new Headers({
      "x-request-id": id,
      baggage: "user=private-value",
      tracestate: "acme=private-value",
    });
    for (const value of parents) headers.append("traceparent", value);
    const url = "http://localhost/api/sessions/private-value/viewers/revoke?token=private-value";
    await app.handle(new Request(url, { method: "POST", headers }));
  };
  const valid = cases[0]?.headers ?? [];
  await Promise.all([one("accepted", valid), one("absent", []), one("duplicate", [...valid, ...valid])]);
  const requests = lines.filter(({ message }) => message === "http_request");
  expect(requests).toHaveLength(3);
  expect(requests.map((line) => line.request_id).sort()).toEqual(["absent", "accepted", "duplicate"]);
  for (const line of requests) {
    expect(line.route).toBe("/api/sessions/{session_id}/viewers/revoke");
    if (line.request_id === "accepted") {
      expect(line).toMatchObject({ trace_id: "4b".repeat(16), parent_span_id: "c7".repeat(8), trace_flags: "00" });
    } else {
      expect(line).not.toHaveProperty("trace_id");
    }
  }
  expect(JSON.stringify(requests)).not.toContain("private-value");
  expect(getContext()).not.toHaveProperty("trace_id");
});

it("keeps unknown path segments out of diagnostics", async () => {
  const lines = sdkLogs();
  const { app } = serve();
  await app.handle(new Request("http://localhost/private-value"));
  expect(lines.find(({ message }) => message === "http_request")).toMatchObject({
    route: "unmatched",
    path: "unmatched",
    status: 404,
  });
  expect(JSON.stringify(lines)).not.toContain("private-value");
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
