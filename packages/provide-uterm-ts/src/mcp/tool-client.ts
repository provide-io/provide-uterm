//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { type HijackAnswer, HijackClient, type HijackTransport } from "../client/hijack-client.ts";
import { sessionPath } from "../client/hijack-guards.ts";
import type { HijackToolClient } from "./hijack-tools.ts";
import type { SessionToolClient } from "./session-tools.ts";

async function answer(request: Promise<HijackAnswer>) {
  const { ok, body } = await request;
  return { ok, data: body };
}

/** Adapt the public HTTP client to the arguments used by the tool bodies. */
export function toolClient(transport: HijackTransport): HijackToolClient & SessionToolClient {
  const http = new HijackClient({ transport });
  return {
    acquire: (worker, { owner, lease_s }) => answer(http.acquire(worker, { owner, leaseS: lease_s })),
    heartbeat: (worker, id, { lease_s }) => answer(http.heartbeat(worker, id, { leaseS: lease_s })),
    snapshot: (worker, id, { wait_ms }) => answer(http.snapshot(worker, id, { waitMs: wait_ms })),
    events: (worker, id, { after_seq, limit }) => answer(http.events(worker, id, { afterSeq: after_seq, limit })),
    send: (worker, id, options) =>
      answer(
        http.send(worker, id, {
          keys: options.keys,
          expectPromptId: options.expect_prompt_id ?? undefined,
          expectRegex: options.expect_regex ?? undefined,
          timeoutMs: options.timeout_ms,
          pollIntervalMs: options.poll_interval_ms,
        }),
      ),
    step: (worker, id) => answer(http.step(worker, id)),
    release: (worker, id) => answer(http.release(worker, id)),
    health: () => answer(http.health()),
    setSessionMode: (id, mode) => answer(http.setSessionMode(id, mode)),
    setInputMode: (id, mode) => answer(http.setInputMode(id, mode)),
    disconnectWorker: (worker) => answer(http.disconnectWorker(worker)),
    listSessions: () => answer(http.listSessions()),
    getSession: (id) => answer(http.getSession(id)),
    sessionSnapshot: (id) => answer(http.sessionSnapshot(id)),
    connectSession: (id) => answer(http.request("POST", `${sessionPath(id)}/connect`)),
    disconnectSession: (id) => answer(http.request("POST", `${sessionPath(id)}/disconnect`)),
    quickConnect: (connector_type, options) =>
      answer(http.request("POST", "/api/connect", { json: { connector_type, ...options } })),
    watchSessionEvents: (id, { timeout_ms, max_events, event_types, pattern }) =>
      answer(
        http.request("GET", `${sessionPath(id)}/events/watch`, {
          params: { timeout_ms, max_events, ...(event_types ? { event_types } : {}), ...(pattern ? { pattern } : {}) },
        }),
      ),
    post: (path, json) => answer(http.request("POST", path, { json })),
    guiScreenshot: (worker, id) => answer(http.guiScreenshot(worker, id)),
    guiClick: (worker, id, { x, y, button }) => answer(http.guiClick(worker, id, x, y, button)),
    guiType: (worker, id, { text }) => answer(http.guiType(worker, id, text)),
    guiKey: (worker, id, { key_name }) => answer(http.guiKey(worker, id, key_name)),
    guiDrag: (worker, id, { start_x, start_y, end_x, end_y }) =>
      answer(http.guiDrag(worker, id, start_x, start_y, end_x, end_y)),
  };
}
