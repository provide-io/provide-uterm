//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { AuditChain, type LogFile, MAX_AUDIT_LINE_BYTES, openLog, verifyAuditLog } from "./index.ts";

const { written: ROWS } = loadGolden<{
  written: {
    name: string;
    ts: number;
    mono_ns: number;
    action: string;
    principal_json: string;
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
    expect(ROWS).toHaveLength(7);
  });

  it.each(ROWS)("is written as the reference writes it: $name", (row) => {
    const chain = new AuditChain(path, { now: () => row.ts, mono: () => BigInt(row.mono_ns) });
    chain.append({
      action: row.action,
      principal: JSON.parse(row.principal_json) as string,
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
  });

  it.each([
    ["a number that is none", { a: Number.NaN }, "it has no JSON form"],
    ["two names that would be one", { "\ud800": 1, "\udfff": 2 }, '{"\\ud800":1,"\\udfff":2}'],
    ["a long text", { a: "x".repeat(600) }, undefined],
    ["a line that is too long", { a: "x".repeat(1000) }, "it is too long"],
    ["a line that is too long in bytes only", { a: "\u2603".repeat(400) }, "it is too long"],
  ])("does not break the log: %s", (_name, detail, text) => {
    const chain = new AuditChain(path, { maxLineBytes: 1000 });
    chain.append({ action: "a", detail });
    chain.append({ action: "b" });
    expect(verifyAuditLog(log(), { expectedHead: chain.head })).toMatchObject({ ok: true, count: 2 });
    expect(details()).toEqual([text === undefined ? detail : { unrepresentable: text }, {}]);
  });

  it("is refused when not even its names fit on a line", () => {
    const chain = new AuditChain(path, { maxLineBytes: 1000 });
    expect(() => chain.append({ action: "a", principal: "p".repeat(1000) })).toThrow(
      "the record is too long for a line",
    );
    expect(existsSync(path)).toBe(false);
    chain.append({ action: "b" });
    expect(verifyAuditLog(log())).toMatchObject({ ok: true, count: 1 });
  });
});

it("writes a line no longer than any reader has to take", () => {
  expect(MAX_AUDIT_LINE_BYTES).toBe(16 * 1024 * 1024);
  const line = (chars: number, maxLineBytes: number) => {
    rmSync(path, { force: true });
    const chain = new AuditChain(path, { maxLineBytes, now: () => 1, mono: () => 1n });
    chain.append({ action: "a", detail: { a: "x".repeat(chars) } });
    return log();
  };
  const whole = line(400, 10_000);
  expect(line(400, whole.length)).toEqual(whole);
  expect(line(400, whole.length - 1).toString()).toContain('"unrepresentable"');
});

describe("the file", () => {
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
