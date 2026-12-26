//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server says about what it keeps, and that it opens and closes it. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import type { MemoryControlPlane } from "../controlplane/index.ts";
import { type LogRecord, setLogSink } from "../telemetry/index.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, NOW, serve, VIEWER } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import { ServerBootstrapError } from "./bootstrap.ts";
import { replicators } from "./control-plane.ts";

const PROCESS_LOCAL = [
  "tunnel_tokens",
  "webhook_registrations",
  "fanout_groups",
  "approvals",
  "leases",
  "live_session_arbitration",
  "session_registry_runtime_state",
];
const NOTES = [
  "Session records, approvals, and hijack leases are in-memory and are lost on restart.",
  "Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
  "Run one active instance of this server.",
];

/** A file of this test's own. */
function database(): string {
  const directory = mkdtempSync(join(tmpdir(), "uterm-server-plane-"));
  onTestFinished(() => rmSync(directory, { recursive: true }));
  return join(directory, "cp.db");
}

describe("what is there after a restart", () => {
  it.each([
    [{}, { control_plane_backend: "memory", durable_state: [] }],
    [
      { control_plane: { backend: "sqlite", database_url: ":memory:" } },
      { control_plane_backend: "sqlite", durable_state: ["resume_tokens"] },
    ],
  ])("is told to whoever is signed in: %j", async (document, told) => {
    const server = serve([], document);
    const path = "/api/durability/capabilities";
    expect((await ask(server, "GET", path, undefined, VIEWER)).body).toEqual({
      ...told,
      process_local_state: PROCESS_LOCAL,
      ha_safe: false,
      notes: ["SQLite mode persists only the resume-token store.", ...NOTES],
    });
    expect((await ask(server, "GET", path, undefined, {})).status).toBe(401);
    expect((await ask(server, "GET", "/api/health")).body.control_plane_backend).toBe(told.control_plane_backend);
  });

  it("is written down when the server starts", async () => {
    vi.stubEnv("KUBERNETES_SERVICE_HOST", "");
    onTestFinished(() => void vi.unstubAllEnvs());
    const { logger, events } = recording();
    await (await serve([], {}, { logger }).app.start())();
    const reason = "nothing of its state is there after a restart";
    expect(events("server_durability")).toEqual([{ backend: "memory", reason }]);
    expect(events("server_may_be_replicated")).toEqual([]);

    vi.stubEnv("KUBERNETES_SERVICE_HOST", "here");
    const stored = recording();
    const path = database();
    const document = { control_plane: { backend: "sqlite", database_url: `sqlite://${path}` } };
    await (await serve([], document, { logger: stored.logger }).app.start())();
    expect(stored.events("server_durability")).toEqual([{ backend: "sqlite", file: path }]);
    expect(stored.events("server_may_be_replicated")).toEqual([]);

    await (await serve([], {}, { logger }).app.start())();
    expect(events("server_may_be_replicated")).toEqual([
      { where: ["Kubernetes"], reason: "its state is not shared between copies: run one alone" },
    ]);
  });
});

it("is written down in the log of the server when no other is given", async () => {
  const lines: LogRecord[] = [];
  onTestFinished(setLogSink((line) => void lines.push(line)));
  await (await serve().app.start())();
  expect(lines.filter(({ msg }) => msg === "server_durability").map(({ name }) => name)).toEqual([
    "provide.uterm.server",
  ]);
});

describe("who may run several copies", () => {
  it.each([
    [{}, []],
    [{ FLY_APP_NAME: "", HOME: "/" }, []],
    [
      { WEBSITE_INSTANCE_ID: "1", K_SERVICE: "1", KUBERNETES_SERVICE_HOST: "1", FLY_APP_NAME: "1" },
      ["Azure App Service", "Cloud Run", "Fly.io", "Kubernetes"],
    ],
    [{ ECS_CONTAINER_METADATA_URI: "1", ECS_CONTAINER_METADATA_URI_V4: "1" }, ["AWS ECS"]],
    [{ ECS_CONTAINER_METADATA_URI_V4: "1" }, ["AWS ECS"]],
  ])("is told by the environment: %j", (environment, found) => {
    expect(replicators(environment)).toEqual(found);
  });
});

describe("the control plane of a server", () => {
  it("is not that of a database of another kind, whose URL is not repeated", () => {
    const url = "postgres://user:hunter2@host/db"; // pragma: allowlist secret
    const bootstrap = () => serve([], { control_plane: { backend: "sqlite", database_url: url } });
    expect(bootstrap).toThrow(ServerBootstrapError);
    expect(bootstrap).toThrow(/^control_plane\.database_url: the database URL is of no kind/);
    // Of a server that keeps its state in memory it means nothing.
    expect(() => serve([], { control_plane: { database_url: url } })).not.toThrow();
  });

  it("is ready before anything is served, and is closed last", async () => {
    const { server, app } = built(() => serve([], { control_plane: { backend: "sqlite", database_url: database() } }));
    const did: string[] = [];
    const { controlPlane } = app;
    const [migrate, close] = [controlPlane.migrate.bind(controlPlane), controlPlane.close.bind(controlPlane)];
    vi.spyOn(controlPlane, "migrate").mockImplementation(async () => {
      await migrate();
      did.push("migrated");
    });
    vi.spyOn(controlPlane, "close").mockImplementation(async () => {
      did.push("closed");
      await close();
    });
    const stop = await server.app.start();
    expect(did).toEqual(["migrated"]);
    await controlPlane.setAuditHead(1, "h");
    await stop();
    expect(did).toEqual(["migrated", "closed"]);
    await expect(controlPlane.getAuditHead()).rejects.toThrow("the control plane is closed");
  });

  it("keeps a server from starting if it does not open, and is closed", async () => {
    const { server, app } = built(() => serve());
    vi.spyOn(app.controlPlane, "migrate").mockRejectedValue(new Error("no disk"));
    const closed = vi.spyOn(app.controlPlane, "close");
    await expect(server.app.start()).rejects.toThrow("no disk");
    expect(closed).toHaveBeenCalledOnce();
    expect(server.app.ready).toBe(false);
  });

  it("is cleared of what is out of date", async () => {
    const document = { control_plane: { reap_interval_s: 10, reap_retention_s: 5 } };
    const { server, app } = built(() => serve([], document));
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    onTestFinished(() => void vi.useRealTimers());
    const reap = vi.spyOn(app.controlPlane as MemoryControlPlane, "reap");
    const stop = await server.app.start();
    await vi.advanceTimersByTimeAsync(9_999);
    expect(reap).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(reap.mock.calls).toEqual([[{ now: NOW, retentionS: 5 }]]);
    const error = new Error("disk full");
    const said = vi.spyOn(app.hub.logger, "error").mockReturnValue(undefined);
    reap.mockRejectedValueOnce(error);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(said.mock.calls).toEqual([[{ error, name: "control_plane_reap" }, "background_service_failed"]]);
    await stop();
  });
});
