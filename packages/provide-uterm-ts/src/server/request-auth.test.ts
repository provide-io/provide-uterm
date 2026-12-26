//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who an upgrade is from: a worker, a caller like any other, or everybody at once in a test of a browser. */

import { describe, expect, it } from "vitest";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { ADMIN, serve } from "../testing/served.ts";

const WORKER = { Authorization: `Bearer ${JWT_AUTH.worker_bearer_token}` };

/** What `path` is answered with when it is to be upgraded: 101 for a conversation. */
async function upgraded(path: string, headers: Record<string, string>, server = serve()): Promise<number> {
  const answer = await server.app.upgrade(new Request(`http://127.0.0.1${path}`, { headers }));
  return answer instanceof Response ? answer.status : 101;
}

describe("a worker", () => {
  it("is known by the workers' token at a worker's socket, and nowhere else", async () => {
    expect(await upgraded("/ws/worker/s1/term", WORKER)).toBe(101);
    expect(await upgraded("/ws/browser/s1/term", WORKER)).toBe(401);
    expect(await upgraded("/ws/worker/s1/term", {})).toBe(401);
    expect(await upgraded("/ws/worker/s1/term", { Authorization: `Bearer ${JWT_AUTH.worker_bearer_token}x` })).toBe(
      401,
    );
  });
});

describe("a browser", () => {
  it("is known as a request is", async () => {
    expect(await upgraded("/ws/browser/s1/term", ADMIN)).toBe(101);
    expect(await upgraded("/ws/browser/s1/term", {})).toBe(401);
  });

  it("is an admin's in a test of one, but no request is", async () => {
    const server = serve(undefined, undefined, { testMode: true });
    expect(await upgraded("/ws/browser/s1/term", {}, server)).toBe(101);
    expect((await server.app.handle(new Request("http://127.0.0.1/api/sessions"))).status).toBe(401);
  });
});
