//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a session can be named is what every kind of route can address. */

import { expect, it } from "vitest";
import { ask, serve } from "../testing/served.ts";

const LONGEST = "a".repeat(200);
const LONGEST_IN_BYTES = "\u00e9".repeat(100);

it.each([
  "s1",
  "a_b-c",
  "a".repeat(65),
  LONGEST,
  "sp\u00e4her",
  "\u65e5\u672c",
  "\u0663",
  "\u00aa",
  "\u2167",
  LONGEST_IN_BYTES,
])("addresses a session it made: %s", async (sessionId) => {
  const server = serve([]);
  const body = { session_id: sessionId, connector_type: "shell", auto_start: false };
  expect((await ask(server, "POST", "/api/sessions", body)).status).toBe(200);
  const path = encodeURIComponent(sessionId);
  // One of each kind: a shared route, and the hub's.
  expect((await ask(server, "GET", `/api/sessions/${path}`)).body.session_id).toBe(sessionId);
  expect((await ask(server, "PATCH", `/api/sessions/${path}`, { display_name: "n" })).body.display_name).toBe("n");
  const mode = await ask(server, "POST", `/worker/${path}/input_mode`, { input_mode: "open" });
  expect([200, 404]).toContain(mode.status);
  expect((await ask(server, "DELETE", `/api/sessions/${path}`)).status).toBe(200);
  expect((await ask(server, "GET", `/api/sessions/${path}`)).status).toBe(404);
});

/** Letters with a mark of their own, and numbers that are no digits. */
it.each([
  "",
  "a.b",
  "a b",
  "a/b",
  "a\u0301",
  "\u0928\u092e\u0938\u094d\u0924\u0947",
  "\u00b2",
  "a\u00bd",
  "\u2460",
  `${LONGEST}a`,
  `${LONGEST_IN_BYTES}\u00e9`,
])("does not make one it could not address: %s", async (sessionId) => {
  const server = serve([]);
  const refused = await ask(server, "POST", "/api/sessions", { session_id: sessionId, connector_type: "shell" });
  expect([refused.status, refused.body.detail]).toEqual([422, expect.stringMatching(/^session_id must /)]);
  if (sessionId !== "") {
    const { status } = await ask(server, "GET", `/api/sessions/${encodeURIComponent(sessionId)}`);
    expect([404, 422]).toContain(status);
  }
  const group = await ask(server, "POST", "/api/fanout/groups", { group_id: "g1", name: "g", worker_ids: [sessionId] });
  expect(group.status).toBe(422);
});
