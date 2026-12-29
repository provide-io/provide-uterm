//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { verifyAuditLog } from "../audit/index.ts";
import { MemoryControlPlane } from "../controlplane/index.ts";
import { getLogger, noopLogger } from "../telemetry/index.ts";
import { loadGolden, loadSpec } from "../testing/golden.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { type AuditHeadStore, AuditLog } from "./audit-log.ts";
import { serveApp } from "./node-http.ts";

vi.mock("../telemetry/index.ts", async (original) => {
  const telemetry = await original<typeof import("../telemetry/index.ts")>();
  return { ...telemetry, getLogger: vi.fn(telemetry.getLogger) };
});

interface Row {
  name: string;
  lines: string | null;
  head: [number, string] | null;
  alarm: string | null;
  ahead: number;
  resumed_seq: number;
}

const { startup } = loadGolden<{ startup: Row[] }>("auditchain_golden.json");

let folder: string;
let path: string;
beforeEach(() => {
  folder = mkdtempSync(join(tmpdir(), "uterm-audit-"));
  path = join(folder, "audit.jsonl");
});
afterEach(() => {
  vi.useRealTimers();
  rmSync(folder, { recursive: true });
});

type Record_ = { action: string; detail: Record<string, unknown> } & Record<string, unknown>;
const records = () =>
  readFileSync(path)
    .toString()
    .trimEnd()
    .split("\n")
    .map((line) => JSON.parse(line) as Record_);

/** A log that says what it said. */
function listening(now?: () => number) {
  const said: [level: string, message: string, fields: Record<string, unknown>][] = [];
  const at = (level: string) => (fields: Record<string, unknown>, message: string) =>
    said.push([level, message, fields]);
  const logger = { debug: at("debug"), info: at("info"), warn: at("warn"), error: at("error") };
  const log = new AuditLog(logger as never, now);
  return { log, said, heard: () => said.map(([level, message]) => `${level} ${message}`) };
}
const settings = (heads: AuditHeadStore) => ({ path, heads, checkpointEveryS: 60 });

const NOBODY = { principal: "", tenant_id: null, session_id: "", session_tenant_id: null };

describe("what is written down", () => {
  it("is said under a name of its own", () => {
    new AuditLog();
    expect(getLogger).toHaveBeenLastCalledWith("provide.uterm.server.audit");
  });

  it("is said, and kept nowhere unless there is a chain", async () => {
    const { log, said } = listening();
    const session = { sessionId: "s1", sessionTenantId: "globex" };
    const [sourceIp, detail] = ["10.0.0.1", { a: 1 }];
    log.record({ action: "session.create", principal: "ada", tenantId: "acme", ...session, sourceIp, detail });
    log.record({ action: "session.delete" });
    expect(said).toEqual([
      [
        "info",
        "audit_event",
        {
          ...{ action: "session.create", principal: "ada", tenant_id: "acme" },
          ...{ session_id: "s1", session_tenant_id: "globex", source_ip: "10.0.0.1", detail: { a: 1 } },
        },
      ],
      ["info", "audit_event", { action: "session.delete", ...NOBODY, source_ip: "", detail: {} }],
    ]);
    const heads = new MemoryControlPlane();
    await log.checkpoint(heads);
    expect(await heads.getAuditHead()).toBeUndefined();
  });

  it("is said without the end of a key's fingerprint, and kept with it", async () => {
    const { log, said } = listening();
    await log.resume(settings(new MemoryControlPlane()));
    const fingerprint = `SHA256:${"abcdefgh".repeat(5)}ijk`;
    const detail = { fingerprint, longer: `${fingerprint}x`, tries: 2 };
    log.record({ action: "ssh_key.add", detail });
    const legible = `SHA256:${"abcdefgh".repeat(4)}...`;
    expect(said[0]?.[2].detail).toEqual({ ...detail, fingerprint: legible });
    expect(records()[0]?.detail).toEqual(detail);
  });

  it("keeps error detail in the audit chain and out of diagnostics", async () => {
    const { log, said } = listening();
    await log.resume(settings(new MemoryControlPlane()));
    const detail = { error: "private-message", method: "jwt" };
    log.record({ action: "auth.failure", detail });
    expect(said[0]?.[2].detail).toEqual({ method: "jwt" });
    expect(records()[0]?.detail).toEqual(detail);
  });

  it("does not fail what somebody did when it cannot be kept", async () => {
    const { log, heard, said } = listening();
    await log.resume(settings(new MemoryControlPlane()));
    mkdirSync(path);
    const { marker } = loadSpec<{ marker: string }>("hosted_diagnostics.json");
    log.record({ action: marker });
    expect(heard()).toEqual(["info audit_event", "warn audit_chain_append_failed"]);
    expect(said[0]?.[2].action).toBe(marker);
    expect(said[1]?.[2]).toEqual({ error: "EISDIR" });
  });
});

describe("the chain the last run left", () => {
  it("has every row", () => expect(startup).toHaveLength(15));

  it.each(startup)("is gone on with, whatever it is: $name", async ({ lines, head, alarm, ahead, resumed_seq }) => {
    if (lines !== null) {
      writeFileSync(path, lines);
    }
    const heads = new MemoryControlPlane();
    if (head !== null) {
      await heads.setAuditHead(...head);
    }
    const { log, heard, said } = listening(() => NOW);
    await log.resume(settings(heads));
    expect(heard()).toEqual([
      ...(alarm === null ? [] : ["error audit_chain_integrity_alarm", "info audit_event"]),
      ...(ahead === 0 ? [] : ["warn audit_chain_ahead_of_checkpoint"]),
    ]);
    if (alarm !== null) {
      expect(said[1]?.[2]).toMatchObject({ action: "audit.chain_integrity_alarm", detail: { reason: alarm } });
      expect(said[0]?.[2]).toEqual(said[1]?.[2].detail);
    }
    if (ahead > 0) {
      expect(said[0]?.[2]).toEqual({ ahead, head_seq: resumed_seq });
    }
    log.record({ action: "next" });
    const [last] = readFileSync(path).toString().trimEnd().split("\n").slice(-1);
    expect(JSON.parse(last as string)).toMatchObject({ seq: resumed_seq + 1, action: "next", ts: NOW });
    if (alarm === null) {
      expect(verifyAuditLog(readFileSync(path)).ok).toBe(true);
    }
  });

  it("raises an alarm that says where it is broken", async () => {
    writeFileSync(path, "no record\n");
    const { log, said } = listening(() => NOW);
    await log.resume(settings(new MemoryControlPlane()));
    expect(said[0]?.[2]).toEqual({ reason: "unparseable line 1", first_bad_seq: 1 });
  });

  it("loses the record that a crash left half written, which is recorded", async () => {
    const { log } = listening();
    await log.resume(settings(new MemoryControlPlane()));
    log.record({ action: "first" });
    const whole = readFileSync(path).toString();
    writeFileSync(path, `${whole}{"seq":2,"ts":17`);
    const next = listening();
    await next.log.resume(settings(new MemoryControlPlane()));
    expect(next.heard()).toEqual(["warn audit_chain_torn_record_cut", "info audit_event"]);
    expect(next.said[0]?.[2]).toEqual({ bytes: 16 });
    expect(next.said[1]?.[2].detail).toEqual({});
    expect(records()).toMatchObject([
      { action: "first" },
      { action: "audit.torn_record_cut", detail: { text: '{"seq":2,"ts":17' } },
    ]);
    expect(verifyAuditLog(readFileSync(path))).toMatchObject({ ok: true, count: 2 });
  });

  it("has its last line ended before the next one", async () => {
    const { log } = listening();
    await log.resume(settings(new MemoryControlPlane()));
    log.record({ action: "first" });
    writeFileSync(path, readFileSync(path).toString().trimEnd());
    const next = listening();
    await next.log.resume(settings(new MemoryControlPlane()));
    next.log.record({ action: "second" });
    next.log.record({ action: "third" });
    expect(verifyAuditLog(readFileSync(path))).toMatchObject({ ok: true, count: 3 });
  });

  it("keeps the server from starting when nobody may read it", async () => {
    mkdirSync(path);
    const { app } = serve([], { audit: { chain_enabled: true, chain_file: path } });
    await expect(serveApp(app)).rejects.toThrow("EISDIR");
    expect(app.ready).toBe(false);
  });
});

describe("a server with a chain", () => {
  const document = () => ({
    audit: { chain_enabled: true, chain_file: path },
    control_plane: { reap_interval_s: 5 },
  });

  it("writes what is done there from its start on", async () => {
    const server = serve([], document());
    await ask(server, "POST", "/api/sessions", { session_id: "early" });
    expect(existsSync(path)).toBe(false);
    const stop = await server.app.start();
    await ask(server, "POST", "/api/sessions", { session_id: "one" });
    await stop();
    expect(records()).toMatchObject([
      { seq: 1, ts: NOW, action: "auth.success", principal: "root" },
      { seq: 2, ts: NOW, action: "session.create", principal: "root", session_id: "one", source_ip: "unknown" },
    ]);
  });

  it("says what it could not do when its head cannot be kept", async () => {
    vi.useFakeTimers();
    const said = vi.fn();
    const server = serve([], document(), { logger: { ...noopLogger, error: said } });
    const stop = await server.app.start();
    const kept = vi.spyOn(MemoryControlPlane.prototype, "setAuditHead").mockRejectedValueOnce(new Error("full"));
    await vi.advanceTimersByTimeAsync(5000);
    kept.mockRestore();
    expect(said).toHaveBeenCalledWith(
      { error: "Error", background_task: "audit_head_checkpoint" },
      "background_service_failed",
    );
    await stop();
  });

  it("remembers how far it goes now and then, and at the end", async () => {
    vi.useFakeTimers();
    const kept = vi.spyOn(MemoryControlPlane.prototype, "setAuditHead");
    const heads = () => kept.mock.calls.map(([seq]) => seq);
    const server = serve([], document());
    const stop = await server.app.start();
    expect(heads()).toEqual([0]);
    await ask(server, "POST", "/api/sessions", { session_id: "one" });
    await vi.advanceTimersByTimeAsync(4999);
    expect(heads()).toEqual([0]);
    await vi.advanceTimersByTimeAsync(1);
    expect(heads()).toEqual([0, 2]);
    await ask(server, "DELETE", "/api/sessions/one");
    await stop();
    expect(heads()).toEqual([0, 2, 4]);
    kept.mockRestore();
  });

  it("leaves nothing running when its address is taken", async () => {
    const other = createServer();
    await new Promise<void>((resolve) => void other.listen(0, "127.0.0.1", resolve));
    const { app } = serve([], document());
    await expect(serveApp(app, { port: (other.address() as AddressInfo).port })).rejects.toThrow("EADDRINUSE");
    expect(app.ready).toBe(false);
    other.close();
  });
});
