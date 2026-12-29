//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, existsSync, fsyncSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { AuditChain, GENESIS_HASH, type LogFile, openLog, resumeAuditLog, verifyAuditLog } from "./index.ts";

vi.mock("node:fs", async (original) => {
  const files = await original<typeof import("node:fs")>();
  return { ...files, fsyncSync: vi.fn(files.fsyncSync) };
});

const { written: ROWS } = loadGolden<{
  written: {
    name: string;
    ts: number;
    mono_ns: number;
    action: string;
    principal_json: string;
    tenant_id: string | null;
    session_tenant_id: string | null;
    detail_json: string;
    line: string;
  }[];
}>("auditchain_golden.json");

let folder: string;
let path: string;
beforeEach(() => {
  folder = mkdtempSync(join(tmpdir(), "uterm-audit-"));
  path = join(folder, "audit.jsonl");
});
afterEach(() => rmSync(folder, { recursive: true }));

const log = () => readFileSync(path);
const details = () =>
  log()
    .toString()
    .trimEnd()
    .split("\n")
    .map((line) => (JSON.parse(line) as { detail: unknown }).detail);

describe("a record", () => {
  it("has every row", () => {
    expect(ROWS).toHaveLength(10);
  });

  it.each(ROWS)("is written as the reference writes it: $name", (row) => {
    const chain = new AuditChain(path, { now: () => row.ts, mono: () => BigInt(row.mono_ns) });
    chain.append({
      action: row.action,
      principal: JSON.parse(row.principal_json) as string,
      tenantId: row.tenant_id,
      sessionTenantId: row.session_tenant_id,
      detail: JSON.parse(row.detail_json) as Record<string, unknown>,
    });
    expect(log().toString()).toBe(row.line);
    expect(verifyAuditLog(log(), { expectedHead: chain.head })).toMatchObject({ ok: true, count: 1 });
  });

  it("goes on from the last one, with a clock of its own", () => {
    const first = new AuditChain(path);
    first.append({ action: "session.create", principal: "ada", sessionId: "s1", sourceIp: "10.0.0.1" });
    const second = new AuditChain(path, { head: first.head });
    second.append({ action: "session.delete" });
    expect(second.head[0]).toBe(2);
    expect(verifyAuditLog(log(), { expectedHead: second.head })).toMatchObject({ ok: true, count: 2 });
    const line = JSON.parse(log().toString().split("\n")[0] as string) as Record<string, unknown>;
    expect(line).toMatchObject({ principal: "ada", session_id: "s1", source_ip: "10.0.0.1" });
    expect(Math.abs((line.ts as number) - Date.now() / 1000)).toBeLessThan(60);
    expect(line.mono_ns).toBeGreaterThan(0);
    const other = JSON.parse(log().toString().split("\n")[1] as string) as Record<string, unknown>;
    const nobody = { principal: "", tenant_id: null, session_id: "", session_tenant_id: null, source_ip: "" };
    expect(other).toMatchObject(nobody);
  });

  it.each([
    ["a number that is none", { a: Number.NaN }, "it has no JSON form"],
    ["two names that would be one", { "\udfff": 1, "\ud800": 2 }, '{"\\udfff":1,"\\ud800":2}'],
    ["a long text", { a: "x".repeat(600) }, undefined],
  ])("does not break the log: %s", (_name, detail, text) => {
    const chain = new AuditChain(path);
    chain.append({ action: "a", detail });
    chain.append({ action: "b" });
    expect(verifyAuditLog(log(), { expectedHead: chain.head })).toMatchObject({ ok: true, count: 2 });
    expect(details()).toEqual([text === undefined ? detail : { unrepresentable: text }, {}]);
  });

  it("is refused when nothing of it could be read back", () => {
    let now = Number.NaN;
    const chain = new AuditChain(path, { now: () => now });
    expect(() => chain.append({ action: "a" })).toThrow("the record has no JSON form");
    expect(existsSync(path)).toBe(false);
    now = 1;
    chain.append({ action: "b" });
    expect(verifyAuditLog(log())).toMatchObject({ ok: true, count: 1 });
  });
});

describe("a record of any length", () => {
  const MANY = 17 * 1024 * 1024;

  it.each([
    ["of plain text", { a: "x".repeat(MANY) }],
    ["of text that is escaped", { a: '\n"'.repeat(MANY / 4) }],
    ["of text outside of ASCII", { a: "\u2603".repeat(MANY / 3) }],
    ["of many values", { a: Array.from({ length: 200_000 }, (_, index) => `${index}`) }],
    ["of many names", Object.fromEntries(Array.from({ length: 100_000 }, (_, index) => [`n${index}`, "x"]))],
  ])("is written whole and verifies, and so does the one behind it: %s", { timeout: 60_000 }, (_name, detail) => {
    const chain = new AuditChain(path);
    chain.append({ action: "a", detail });
    chain.append({ action: "b" });
    const contents = log();
    expect(contents.includes("unrepresentable")).toBe(false);
    expect(verifyAuditLog(contents, { expectedHead: chain.head })).toMatchObject({ ok: true, count: 2 });
    expect(AuditChain.resume(path, chain.head)).toMatchObject({ alarm: undefined, torn: undefined });
    // The crash that cuts it short is no tampering.
    const cut = contents.subarray(0, contents.indexOf(10) - 80);
    const { torn, ...resumed } = resumeAuditLog(cut, undefined);
    expect(resumed).toMatchObject({ alarm: undefined, head: [0, GENESIS_HASH] });
    expect(torn?.length).toBe(cut.length);
  });
});

describe("the file", () => {
  it("is closed when it is no longer needed", () => {
    const file = openLog(path);
    expect(file.size()).toBe(0);
    file.close();
    expect(() => file.size()).toThrow("EBADF");
  });

  it("is on the disk when a record was written", () => {
    vi.mocked(fsyncSync).mockClear();
    new AuditChain(path).append({ action: "a" });
    expect(fsyncSync).toHaveBeenCalledExactlyOnceWith(expect.any(Number));
  });

  it("is its owner's alone, also when it was not", () => {
    new AuditChain(path).append({ action: "a" });
    expect(statSync(path).mode & 0o777).toBe(0o600);
    chmodSync(path, 0o644);
    new AuditChain(path).append({ action: "a" });
    expect(statSync(path).mode & 0o777).toBe(0o600);
  });
});

/** A disk that fails where it is told to. */
class Disk {
  data = Buffer.alloc(0);
  /** How much one write takes. */
  most = Number.POSITIVE_INFINITY;
  /** What fails next, and how often. */
  failing = new Map<"write" | "sync" | "cut", number>();
  open = 0;

  #check(what: "write" | "sync" | "cut"): void {
    const left = this.failing.get(what) ?? 0;
    if (left > 0) {
      this.failing.set(what, left - 1);
      throw new Error(`${what} failed`);
    }
  }

  readonly file = (): LogFile => {
    this.open += 1;
    return {
      size: () => this.data.length,
      write: (data) => {
        const taken = data.subarray(0, this.most);
        if (this.data.length % 2 === 1) {
          this.#check("write");
        }
        this.data = Buffer.concat([this.data, taken]);
        return taken.length;
      },
      sync: () => this.#check("sync"),
      cut: (size) => {
        this.#check("cut");
        this.data = this.data.subarray(0, size);
      },
      close: () => {
        this.open -= 1;
      },
    };
  };
}

describe("a disk that is full, or gone", () => {
  const start = () => {
    const disk = new Disk();
    const chain = new AuditChain(path, { open: disk.file });
    chain.append({ action: "first" });
    return { disk, chain, whole: disk.data };
  };
  const verified = (disk: Disk) => verifyAuditLog(disk.data);

  it("gets the rest of a line it took a part of", () => {
    const { disk, chain } = start();
    disk.most = 7;
    chain.append({ action: "second" });
    expect(verified(disk)).toMatchObject({ ok: true, count: 2 });
    expect(disk.open).toBe(0);
  });

  it.each(["write", "sync"] as const)("has a record taken back whose %s failed", (what) => {
    const { disk, chain, whole } = start();
    const { head } = chain;
    disk.most = 3;
    disk.failing.set(what, 1);
    expect(() => chain.append({ action: "second" })).toThrow(`${what} failed`);
    expect([disk.data, chain.head, disk.open]).toEqual([whole, head, 0]);
    chain.append({ action: "third" });
    expect(verified(disk)).toMatchObject({ ok: true, count: 2 });
  });

  it("gets nothing more until what is there of a record is taken back", () => {
    const { disk, chain, whole } = start();
    disk.failing.set("sync", 1).set("cut", 2);
    expect(() => chain.append({ action: "second" })).toThrow("cut failed");
    const torn = disk.data;
    expect(torn.length).toBeGreaterThan(whole.length);
    expect(() => chain.append({ action: "third" })).toThrow("cut failed");
    expect(disk.data).toEqual(torn);
    chain.append({ action: "fourth" });
    expect(verified(disk)).toMatchObject({ ok: true, count: 2 });
  });

  it("does not make another file longer that has taken its place", () => {
    const { disk, chain } = start();
    disk.failing.set("sync", 1).set("cut", 1);
    expect(() => chain.append({ action: "second" })).toThrow();
    disk.data = Buffer.alloc(0);
    chain.append({ action: "third" });
    expect(disk.data.subarray(0, 1).toString()).toBe("{");
    expect(disk.failing.get("cut")).toBe(0);
  });

  it("is not cut where there is nothing to cut", () => {
    const { disk, chain, whole } = start();
    disk.failing.set("sync", 1).set("cut", 1);
    expect(() => chain.append({ action: "second" })).toThrow();
    disk.data = Buffer.from(whole);
    disk.failing.set("cut", 1);
    chain.append({ action: "third" });
    expect(disk.failing.get("cut")).toBe(1);
    expect(verified(disk)).toMatchObject({ ok: true, count: 2 });
  });
});

it("takes a record back from a real file", () => {
  new AuditChain(path).append({ action: "first" });
  const whole = log();
  const failing = new AuditChain(path, {
    open: (at) => ({
      ...openLog(at),
      sync: () => {
        expect(log().length).toBeGreaterThan(whole.length);
        throw new Error("sync failed");
      },
    }),
  });
  expect(() => failing.append({ action: "second" })).toThrow("sync failed");
  expect(log()).toEqual(whole);
});

it("says where it cannot write", () => {
  writeFileSync(join(folder, "file"), "");
  expect(() => new AuditChain(join(folder, "file", "audit.jsonl")).append({ action: "a" })).toThrow("ENOTDIR");
});
