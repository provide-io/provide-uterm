//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { ask, serve, VIEWER } from "../testing/served.ts";
import { joinWorker } from "../testing/socket-harness.ts";

const session = { connector_type: "external", session_id: "external-1", auto_start: true, input_mode: "open" };
const path = "/api/sessions/external-1";

it.each([true, false])(
  "reflects worker presence without spawning a local connector (configured %s)",
  async (configured) => {
    const server = serve(configured ? [session] : []);
    const { hub, registry } = server;
    if (!configured) expect((await ask(server, "POST", "/api/sessions", session)).status).toBe(200);
    const status = () => registry.status(session.session_id);
    expect(status()).toMatchObject({
      auto_start: false,
      input_mode: "hijack",
      connected: false,
      lifecycle_state: "stopped",
    });
    expect((await ask(server, "POST", `${path}/connect`)).body.connected).toBe(false);
    const worker = await joinWorker(hub, session.session_id);
    try {
      await worker.say({ type: "worker_hello", input_mode: "open" });
      expect((await ask(server, "GET", path)).body).toMatchObject({ connected: true, lifecycle_state: "running" });
      expect((await ask(server, "POST", `${path}/disconnect`)).body.connected).toBe(true);
      expect(
        (await ask(server, "POST", "/worker/external-1/hijack/acquire", { owner: "me", lease_s: 60 })).status,
      ).toBe(200);
      const lease = hub.registry.get(session.session_id)?.hijackSession;
      expect(lease).toBeDefined();
      expect((await ask(server, "PATCH", path, { input_mode: "open", auto_start: true })).body).toMatchObject({
        auto_start: false,
        input_mode: "hijack",
      });
      expect((await ask(server, "PATCH", path, { connector_config: { cmd: "bad" } })).status).toBe(422);
      expect((await ask(server, "POST", `${path}/mode`, { input_mode: "open" })).body).toMatchObject({
        input_mode: "hijack",
      });
      expect(hub.registry.get(session.session_id)?.hijackSession).toBe(lease);
      expect((await ask(server, "POST", "/worker/external-1/input_mode", { input_mode: "open" })).body).toMatchObject({
        ok: true,
        input_mode: "hijack",
      });
    } finally {
      await worker.leave();
    }
    expect(status()).toMatchObject({ connected: false, lifecycle_state: "stopped" });
  },
);

it("rejects external sessions that cannot identify a portable worker or configure a host connector", async () => {
  const server = serve([]);
  for (const changes of [
    { session_id: undefined },
    { input_mode: "invalid" },
    { session_id: "_wrong" },
    { session_id: "a".repeat(65) },
    { connector_config: { command: "cmd" } },
  ]) {
    const bad = { ...session, ...changes };
    expect(() => serve([bad])).toThrow();
    expect((await ask(server, "POST", "/api/sessions", bad)).status).toBe(422);
  }
  expect((await ask(server, "POST", "/api/sessions", session, VIEWER)).status).toBe(403);
});

it("locks the mode when an external definition is added for a connected worker", async () => {
  const server = serve([]);
  const { hub } = server;
  const worker = await joinWorker(hub, session.session_id);
  try {
    await worker.say({ type: "worker_hello", input_mode: "open" });
    expect(hub.registry.get(session.session_id)?.inputMode).toBe("open");
    expect((await ask(server, "POST", "/api/sessions", { ...session, connector_config: {} })).status).toBe(200);
    expect(hub.registry.get(session.session_id)?.inputMode).toBe("hijack");
  } finally {
    await worker.leave();
  }
});

it.each([true, false])("records external stream and snapshots only when enabled (%s)", async (enabled) => {
  const { runtimes, hub } = serve([{ ...session, recording_enabled: enabled }], {
    recording: { store_type: "memory", redact_sensitive: true },
  });
  const worker = await joinWorker(hub, session.session_id);
  try {
    await worker.type("visible");
    await worker.say({ type: "snapshot", screen: "password=example", ansi_repaint: "repaint-only" });
    expect(hub.registry.get(session.session_id)?.lastSnapshot?.ansi_repaint).toBe("repaint-only");
  } finally {
    await worker.leave();
  }
  const entries = await runtimes.recordingStore.getEntries(session.session_id);
  if (enabled) {
    expect(entries.map((e) => e.event)).toEqual(["log_start", "term", "read", "annotation", "log_stop"]);
    expect(JSON.stringify(entries)).toContain("visible");
    expect(JSON.stringify(entries)).not.toContain("repaint-only");
    expect(JSON.stringify(entries)).not.toContain("password=example");
  } else expect(entries).toEqual([]);
  await runtimes.stopAll();
});

it("omits ANSI repaint when output rules apply and does not record unregistered workers", async () => {
  const { hub, runtimes } = serve(
    [],
    { recording: { store_type: "memory", enabled_by_default: true } },
    { outputPolicy: async () => [] },
  );
  const worker = await joinWorker(hub, "anonymous");
  try {
    await worker.say({ type: "snapshot", screen: "visible", ansi_repaint: "raw" });
    expect(hub.registry.get("anonymous")?.lastSnapshot).toMatchObject({ screen: "visible" });
    expect(hub.registry.get("anonymous")?.lastSnapshot).not.toHaveProperty("ansi_repaint");
  } finally {
    await worker.leave();
  }
  expect(await runtimes.recordingStore.getEntries("anonymous")).toEqual([]);
  await runtimes.stopAll();
});
