//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** No request has a body of more than 2 MiB, to the server or to a manager, whichever route it is for. */

import { once } from "node:events";
import { request } from "node:http";
import { text } from "node:stream/consumers";
import { describe, expect, it, onTestFinished } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { managed } from "../testing/managed.ts";
import { ADMIN, serve } from "../testing/served.ts";
import { MAX_BODY_BYTES, type ServedApp, serveApp } from "./node-http.ts";

interface Row {
  app: "server" | "manager";
  who: string | null;
  method: string;
  path: string;
  before: string;
  after: string;
  bytes: number;
  declared: boolean;
  status: number;
  answer?: unknown;
}
const golden = loadGolden<{ max_body_bytes: number; lengths: Row[] }>("jsonnesting_golden.json");

const TOKEN = "manager-token"; // pragma: allowlist secret
const APPS: Record<Row["app"], () => { app: ServedApp; admin: Record<string, string> }> = {
  server: () => ({ app: serve().app, admin: ADMIN }),
  manager: () => ({
    app: managed({ options: { env: { UTERM_MANAGER_API_TOKEN: TOKEN } } }).app,
    admin: { Authorization: `Bearer ${TOKEN}` },
  }),
};

/** Send `pieces` to `app`, and give what it says. */
async function send(app: ServedApp, method: string, path: string, headers: object, pieces: readonly string[]) {
  const server = await serveApp(app);
  onTestFinished(() => server.close());
  const asking = request(new URL(path, server.baseUrl), { method, headers: { ...headers }, agent: false });
  const answered = once(asking, "response");
  const over = once(asking, "close");
  for (const piece of pieces) {
    asking.write(piece);
  }
  asking.end();
  const [answer] = await answered;
  const body = JSON.parse(await text(answer));
  await over;
  return { status: answer.statusCode, connection: answer.headers.connection, body };
}

describe("a request's body", () => {
  it("may be as long as the reference has it", () => {
    expect(MAX_BODY_BYTES).toBe(golden.max_body_bytes);
  });

  it.each(golden.lengths)("$app: $method $path by $who, $bytes, declared: $declared", async (row) => {
    const { app, admin } = APPS[row.app]();
    const { before, after, bytes, declared } = row;
    const body = `${before}${"a".repeat(bytes - before.length - after.length)}${after}`;
    const headers = {
      "Content-Type": "application/json",
      ...(row.who !== null && admin),
      ...(declared && { "Content-Length": bytes }),
    };
    const answer = await send(app, row.method, row.path, headers, [body.slice(0, 100_000), body.slice(100_000)]);
    expect(answer.status).toBe(row.status);
    if (row.answer !== undefined) {
      expect(answer).toEqual({ status: 413, connection: "close", body: row.answer });
    }
  });

  it("is not waited for when it says that it is too long", async () => {
    const { app } = APPS.server();
    const server = await serveApp(app);
    onTestFinished(() => server.close());
    for (const method of ["POST", "GET"]) {
      const asking = request(server.baseUrl, { method, headers: { "Content-Length": MAX_BODY_BYTES + 1 } });
      asking.flushHeaders();
      const [answer] = await once(asking, "response");
      expect(answer.statusCode).toBe(413);
      // Nor for its end, which does not come.
      await once(answer.resume(), "close");
      asking.on("error", () => undefined).destroy();
    }
  });
});
