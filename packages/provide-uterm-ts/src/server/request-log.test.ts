//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, expect, it, vi } from "vitest";
import { loggedRequest } from "./request-log.ts";

const metric = vi.fn();
const logger = { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() };
const answered = (response: () => Promise<Response>, headers: Record<string, string> = {}) =>
  loggedRequest(
    new Request("http://localhost/a%20b?c=d", { headers }),
    response,
    { store: { metric } } as never,
    logger as never,
  );
afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

it.each([
  [200, []],
  [399, []],
  [400, ["http_requests_4xx_total"]],
  [499, ["http_requests_4xx_total"]],
  [500, ["http_requests_5xx_total"]],
  [599, ["http_requests_5xx_total"]],
])("counts an answer by its status: %i", async (status, counted) => {
  await answered(async () => new Response(null, { status }));
  expect(metric.mock.calls.flat()).toEqual(["http_requests_total", ...counted]);
});

it.each([":", "%3A"])("shows a part of a key's fingerprint in a path: SHA256%s", async (colon) => {
  const [shown, hidden] = [`SHA256${colon}${"a/B+%2F%2b0Z".repeat(4)}`, "%2Fbcdefghi+/"];
  const request = new Request(`http://localhost/api/ssh-keys/${shown}${hidden}`);
  await loggedRequest(request, async () => new Response(), { store: { metric } } as never, logger as never);
  expect(logger.info.mock.calls[0]?.[0].path).toBe(`/api/ssh-keys/${shown}...`);
});

it("says how long the answer took, in hundredths of a millisecond", async () => {
  vi.spyOn(performance, "now").mockReturnValueOnce(1000).mockReturnValueOnce(1012.3456);
  await answered(async () => new Response());
  expect(logger.info).toHaveBeenCalledExactlyOnceWith(
    { request_id: expect.any(String), method: "GET", path: "/a%20b", status: 200, duration_ms: 12.35 },
    "http_request",
  );
});

it("goes by the name that the request has, and else by one of its own", async () => {
  const id = async (headers?: Record<string, string>) =>
    (await answered(async () => new Response(), headers)).headers.get("x-request-id");
  expect(await id({ "x-request-id": "given-1" })).toBe("given-1");
  expect(await id()).toMatch(/^[0-9a-f-]{36}$/);
  expect(await id({ "x-request-id": "no name" })).toMatch(/^[0-9a-f-]{36}$/);
});
