//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the SQLite backend does with a file, which the one in memory does not have. */

import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  ControlPlaneConnectionError,
  DEFAULT_CAPABILITIES,
  databasePath,
  SqliteControlPlane,
  transact,
} from "./index.ts";

vi.mock("node:os", async (original) => {
  const os = await original<typeof import("node:os")>();
  return { ...os, homedir: vi.fn(os.homedir) };
});

const { database_url: URLS } = loadGolden<{
  database_url: { url: string; path: string | null; error: string | null }[];
}>("controlplane_golden.json");

const NOW = 1000;
const LEASE = { sessionId: "s", hijackId: "h", owner: "ann", leaseExpiresAt: 2000, createdAt: 1 };
const KEY = {
  fingerprint: "f",
  publicKey: "k",
  keyType: "t",
  name: "n",
  subjectId: "ann",
  role: "viewer",
  createdAt: 1,
  createdBy: "ann",
  lastSeenAt: 1,
};

let dir: string;
let path: string;
const planes: SqliteControlPlane[] = [];

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "uterm-plane-"));
  path = join(dir, "cp.db");
});

afterEach(async () => {
  await Promise.all(planes.splice(0).map((plane) => plane.close()));
  rmSync(dir, { recursive: true });
});

/** A plane over `url`, closed when the test is over. */
function planeAt(url = path): SqliteControlPlane {
  const plane = new SqliteControlPlane({ databaseUrl: url }, () => NOW);
  planes.push(plane);
  return plane;
}

/** What `statement` finds in the file, read by somebody else. */
function peek(statement: string): Record<string, unknown>[] {
  const database = new DatabaseSync(path);
  try {
    return database
      .prepare(statement)
      .all()
      .map((row) => ({ ...row }));
  } finally {
    database.close();
  }
}

/** Do something to the file as another program. */
function meddle(statements: string): void {
  const database = new DatabaseSync(path, { defensive: false });
  database.exec(statements);
  database.close();
}

describe("which file a URL names", () => {
  it.each(URLS)("reads $url as the reference does", ({ url, path: named, error }) => {
    if (error === null) {
      expect(databasePath(url)).toBe(named);
    } else {
      expect(() => databasePath(url)).toThrow(new ControlPlaneConnectionError(error));
    }
  });

  it.each([
    ["sqlite:/srv/%C3%A9.db", "/srv/é.db"],
    ["sqlite:///srv/100%.db", "/srv/100%.db"],
    ["sqlite:///C:", "C:"],
    ["sqlite:///Cx:/a", "/Cx:/a"],
  ])("reads %s", (url, named) => {
    expect(databasePath(url)).toBe(named);
  });
});

describe("opening", () => {
  it("makes the directories, and a file that is nobody else's", async () => {
    path = join(dir, "a", "b", "cp.db");
    await planeAt(`sqlite://${path}`).migrate();
    expect(statSync(path).mode & 0o777).toBe(0o600);
    expect(statSync(`${path}-wal`).mode & 0o777).toBe(0o600);
    expect(peek("PRAGMA journal_mode")).toEqual([{ journal_mode: "wal" }]);
  });

  it("finds a home directory", async () => {
    vi.mocked(homedir).mockReturnValue(dir);
    await planeAt("~/cp.db").migrate();
    expect(existsSync(path)).toBe(true);
    await expect(planeAt("~").migrate()).rejects.toThrow("EISDIR");
    // It is that directory, and not one of the name "~" here.
    expect(existsSync("~")).toBe(false);
    await planeAt(join(dir, "cp~")).migrate();
    expect(existsSync(join(dir, "cp~"))).toBe(true);
  });

  it("has what it can do and the time of the clock from nobody else", async () => {
    vi.spyOn(Date, "now").mockReturnValue(5000);
    const plane = new SqliteControlPlane({ databaseUrl: path });
    planes.push(plane);
    expect(plane.capabilities).toBe(DEFAULT_CAPABILITIES);
    await plane.setAuditHead(1, "h").catch(() => undefined);
    await plane.migrate();
    vi.mocked(Date.now).mockRestore();
    expect(peek("SELECT DISTINCT applied_at FROM cp_schema_version")).toEqual([{ applied_at: 5 }]);
    const capabilities = { ...DEFAULT_CAPABILITIES };
    expect(new SqliteControlPlane({ capabilities }).capabilities).toBe(capabilities);
  });

  it("takes a file that others may read away from them, and those beside it", async () => {
    const first = planeAt();
    await first.migrate();
    const files = ["", "-wal", "-shm"].map((beside) => `${path}${beside}`);
    for (const file of files) {
      chmodSync(file, 0o644);
    }
    // The first is still open, so that none of them goes.
    await planeAt().migrate();
    expect(files.map((file) => statSync(file).mode & 0o777)).toEqual([0o600, 0o600, 0o600]);
  });

  it("does not name a file that does not open", async () => {
    writeFileSync(join(dir, "file"), "");
    const failed = "failed to initialize sqlite control-plane connection: ";
    const refused = planeAt(join(dir, "file", "cp.db")).migrate();
    await expect(refused).rejects.toThrow(/connection: E[A-Z]+$/);
    await expect(refused).rejects.toBeInstanceOf(ControlPlaneConnectionError);
    await expect(planeAt(dir).begin()).rejects.toThrow(new ControlPlaneConnectionError(`${failed}EISDIR`));
    writeFileSync(path, "this is no database, and longer than the header of one".repeat(3));
    await expect(planeAt().migrate()).rejects.toThrow(
      new ControlPlaneConnectionError(`${failed}file is not a database`),
    );
  });

  it("refuses the file of a newer program, and lets go of it", async () => {
    await planeAt().migrate();
    meddle("INSERT INTO cp_schema_version VALUES(6, 1)");
    const plane = planeAt();
    await expect(plane.migrate()).rejects.toThrow("its schema is version 6, and this program knows 5");
    // It has let go of the file and of its turn.
    meddle("DELETE FROM cp_schema_version WHERE version = 6");
    await expect(plane.migrate()).resolves.toBeUndefined();
  });

  it.each([
    ["runs what does more than compute", "SELECT load_extension('x')", "unsafe use of load_extension()"],
    ["runs what only a schema is not trusted with", "SELECT rtreedepth(x'0000')", "unsafe use of rtreedepth()"],
    ["writes what an index is made of", "DELETE FROM v_data", "table v_data may not be modified"],
  ])("refuses a file whose schema %s", async (_name, action, message) => {
    const plane = planeAt();
    await plane.migrate();
    meddle(`CREATE VIRTUAL TABLE v USING fts5(a);
      CREATE TRIGGER t AFTER INSERT ON cp_leases BEGIN ${action}; END`);
    await expect(transact(plane, (tx) => tx.leases.putLease(LEASE))).rejects.toThrow(message);
  });

  it("refuses a value of more than 16 MiB", async () => {
    const plane = planeAt();
    await plane.migrate();
    const owner = "x".repeat(16 * 1024 * 1024 + 1);
    await expect(transact(plane, (tx) => tx.leases.putLease({ ...LEASE, owner }))).rejects.toThrow(
      "string or blob too big",
    );
  });

  it("is there after a restart, unless it is in memory", async () => {
    for (const [url, left] of [[path, LEASE] as const, [":memory:", undefined] as const]) {
      const plane = planeAt(url);
      await plane.migrate();
      await transact(plane, (tx) => tx.leases.putLease(LEASE));
      await plane.setAuditHead(3, "hash");
      await plane.close();
      await plane.close();
      await expect(plane.getAuditHead()).rejects.toThrow("the control plane is closed");
      const next = planeAt(url);
      await next.migrate();
      expect(await transact(next, (tx) => tx.leases.getLease("s"))).toEqual(left);
      expect(await next.getAuditHead()).toEqual(left && [3, "hash"]);
    }
    expect(existsSync(":memory:")).toBe(false);
  });
});

describe("the schema", () => {
  const versions = "SELECT * FROM cp_schema_version ORDER BY version";

  it("is built once", async () => {
    await planeAt().migrate();
    const all = [1, 2, 3, 4, 5].map((version) => ({ version, applied_at: NOW }));
    expect(peek(versions)).toEqual(all);
    await planeAt().migrate();
    expect(peek(versions)).toEqual(all);
  });

  it("is brought forward from an older one", async () => {
    await planeAt().migrate();
    meddle(`DROP TABLE cp_ssh_keys; DELETE FROM cp_schema_version WHERE version > 3;
      INSERT INTO cp_resume_tokens VALUES('old', 's', 'admin', 1, 9e9, 0, NULL, NULL);
      UPDATE cp_schema_version SET applied_at = 1; INSERT INTO cp_audit_head VALUES(1, 9, 'hash', 1)`);
    const plane = planeAt();
    await plane.migrate();
    expect(peek(versions).map((row) => row.applied_at)).toEqual([1, 1, 1, NOW, NOW]);
    expect(peek("SELECT * FROM cp_resume_tokens")).toEqual([]);
    expect(await plane.getAuditHead()).toEqual([9, "hash"]);
    expect(await transact(plane, (tx) => tx.sshKeys.countSshKeys())).toBe(0);
  });

  it("is left as it was if a step fails", async () => {
    // Its index cannot be made on a table without the column.
    meddle("CREATE TABLE cp_ssh_keys(fingerprint TEXT)");
    const plane = planeAt();
    const failed = "failed to apply control-plane migration: no such column: tenant_id";
    await expect(plane.migrate()).rejects.toThrow(new ControlPlaneConnectionError(failed));
    expect(peek(versions)).toEqual([]);
    expect(peek("SELECT name FROM sqlite_master WHERE name = 'cp_leases'")).toEqual([]);
    meddle("DROP TABLE cp_ssh_keys");
    await expect(plane.migrate()).resolves.toBeUndefined();
  });

  it("says why it does not begin", async () => {
    const plane = planeAt();
    await plane.migrate();
    meddle("PRAGMA user_version=1");
    const ended = vi.spyOn(DatabaseSync.prototype, "exec").mockImplementation(() => {
      throw new Error("disk I/O error");
    });
    await expect(plane.migrate()).rejects.toThrow("failed to apply control-plane migration: disk I/O error");
    // It does not wait for what is not going to end.
    expect(ended).toHaveBeenCalledTimes(1);
    ended.mockRestore();
    await expect(plane.migrate()).resolves.toBeUndefined();
  });
});

describe("a unit of work", () => {
  it("waits for the one before, and sees what it wrote", async () => {
    const plane = planeAt();
    await plane.migrate();
    const first = await plane.begin();
    let seen: unknown = "nothing yet";
    const second = transact(plane, async (tx) => {
      seen = await tx.leases.getLease("s");
    });
    await first.leases.putLease(LEASE);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(seen).toBe("nothing yet");
    await first.commit();
    await second;
    expect(seen).toEqual(LEASE);
  });

  it("leaves nothing of what fails, and lets the next one begin", async () => {
    const plane = planeAt();
    await plane.migrate();
    const work = transact(plane, async (tx) => {
      await tx.leases.putLease(LEASE);
      throw new Error("no");
    });
    await expect(work).rejects.toThrow("no");
    expect(await transact(plane, (tx) => tx.leases.getLease("s"))).toBeUndefined();
  });

  it("ends once", async () => {
    const plane = planeAt();
    await plane.migrate();
    const first = await plane.begin();
    expect(first.closed).toBe(false);
    await first.rollback();
    expect(first.closed).toBe(true);
    const second = await plane.begin();
    // The one that has ended does not end this one.
    await first.commit();
    await first.rollback();
    await second.leases.putLease(LEASE);
    await second.commit();
    expect(peek("SELECT owner FROM cp_leases")).toEqual([{ owner: "ann" }]);
  });

  it("is taken back if it cannot be stored", async () => {
    const plane = planeAt();
    await plane.migrate();
    // Checked when everything is stored, and not before.
    meddle(`CREATE TABLE a(id INTEGER PRIMARY KEY);
      CREATE TABLE b(id INTEGER REFERENCES a(id) DEFERRABLE INITIALLY DEFERRED);
      CREATE TRIGGER t AFTER INSERT ON cp_leases BEGIN INSERT INTO b VALUES(7); END`);
    await expect(transact(plane, (tx) => tx.leases.putLease(LEASE))).rejects.toThrow("FOREIGN KEY constraint failed");
    meddle("DROP TRIGGER t");
    expect(await transact(plane, (tx) => tx.leases.getLease("s"))).toBeUndefined();
  });

  it("waits for another process without holding this one up", async () => {
    const plane = planeAt();
    await plane.migrate();
    const other = new DatabaseSync(path);
    other.exec("BEGIN IMMEDIATE");
    let turns = 0;
    const ticking = setInterval(() => {
      turns += 1;
      if (turns === 20) {
        other.exec("COMMIT");
      }
    }, 5);
    await transact(plane, (tx) => tx.leases.putLease(LEASE));
    clearInterval(ticking);
    other.close();
    expect(turns).toBeGreaterThanOrEqual(20);
  });

  it("gives up on a process that does not end, and can be tried again", async () => {
    const plane = planeAt();
    await plane.migrate();
    const other = new DatabaseSync(path);
    other.exec("BEGIN IMMEDIATE");
    let now = 0;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => {
      now += 2500;
      return now;
    });
    await expect(plane.begin()).rejects.toThrow("database is locked");
    // Asked when it began, after the first refusal and after the second.
    expect(clock).toHaveBeenCalledTimes(3);
    clock.mockRestore();
    other.exec("COMMIT");
    other.close();
    await expect(transact(plane, (tx) => tx.leases.putLease(LEASE))).resolves.toBeUndefined();
  });
});

describe("rows", () => {
  it("dates the row of a lease that is cleared, and reaps it later", async () => {
    const plane = planeAt();
    await plane.migrate();
    await transact(plane, (tx) => tx.leases.putLease(LEASE));
    await transact(plane, (tx) => tx.leases.clearLease("s"));
    expect(await transact(plane, (tx) => tx.leases.getLease("s"))).toBeUndefined();
    expect(peek("SELECT deleted_at FROM cp_leases")).toEqual([{ deleted_at: NOW }]);
    expect(await plane.reap({ now: NOW + 101, retentionS: 100 })).toBe(1);
  });

  it("dates the row of a session that is deleted", async () => {
    const plane = planeAt();
    await plane.migrate();
    const session = {
      sessionId: "s",
      displayName: "S",
      connectorType: "shell",
      visibility: "public",
      lifecycleState: "running",
      createdAt: 1,
      updatedAt: 1,
    } as const;
    await transact(plane, (tx) => tx.sessions.upsertSession(session));
    await transact(plane, (tx) => tx.sessions.upsertSession({ ...session, displayName: "T", owner: "ann" }));
    await transact(plane, (tx) => tx.sessions.markDeleted("s", 5));
    expect(await transact(plane, (tx) => tx.sessions.getSession("s"))).toStrictEqual({
      ...session,
      displayName: "T",
      owner: "ann",
      lifecycleState: "deleted",
      updatedAt: 5,
      deletedAt: 5,
    });
  });

  it("keeps whether a resume token had the hijack", async () => {
    const plane = planeAt();
    await plane.migrate();
    const token = { tokenValue: "t", sessionId: "s", role: "admin", createdAt: 1, expiresAt: 2.5 };
    const kept = async (wasHijackOwner?: boolean) => {
      await transact(plane, (tx) =>
        tx.tokens.createResumeToken(wasHijackOwner === undefined ? token : { ...token, wasHijackOwner }),
      );
      return transact(plane, (tx) => tx.tokens.getResumeToken("t"));
    };
    expect(await kept()).toStrictEqual({ ...token, wasHijackOwner: false });
    expect(await kept(true)).toStrictEqual({ ...token, wasHijackOwner: true });
    Object.assign(token, { holder: '["link", "x"]' });
    expect(await kept()).toStrictEqual({ ...token, wasHijackOwner: false });
  });

  it("gives a target without a configuration an empty one", async () => {
    const plane = planeAt();
    await plane.migrate();
    const target = {
      targetId: "t",
      tenantId: "red",
      displayName: "T",
      protocol: "rfb",
      width: 1,
      height: 2,
      createdAt: 1,
    };
    await transact(plane, (tx) => tx.graphicalTargets.putTarget(target));
    const stored = { ...target, isSystem: false, isStatic: false, config: {} };
    expect(await transact(plane, (tx) => tx.graphicalTargets.getTarget("t"))).toStrictEqual(stored);
  });

  it.each([
    ["last_seen_at", "'soon'", "cp_ssh_keys.last_seen_at holds no number"],
    ["name", "x'00'", "cp_ssh_keys.name holds no string"],
  ])("are refused if another program wrote %s as something else", async (column, value, message) => {
    const plane = planeAt();
    await plane.migrate();
    await transact(plane, (tx) => tx.sshKeys.addSshKey(KEY));
    meddle(`UPDATE cp_ssh_keys SET ${column} = ${value}`);
    await expect(transact(plane, (tx) => tx.sshKeys.getSshKey("f"))).rejects.toThrow(message);
  });

  it("refuses a flag and a document that are none", async () => {
    const plane = planeAt();
    await plane.migrate();
    const target = { targetId: "t", tenantId: "", displayName: "", protocol: "", width: 1, height: 2, createdAt: 1 };
    await transact(plane, (tx) => tx.graphicalTargets.putTarget(target));
    const get = () => transact(plane, (tx) => tx.graphicalTargets.getTarget("t"));
    meddle("UPDATE cp_graphical_targets SET is_system = 'yes'");
    await expect(get()).rejects.toThrow("cp_graphical_targets.is_system holds no flag");
    meddle("UPDATE cp_graphical_targets SET is_system = 0, config = x'00'");
    await expect(get()).rejects.toThrow("cp_graphical_targets.config holds no json");
  });

  it("makes the log beside the database short when it reaps", async () => {
    const plane = planeAt();
    await plane.migrate();
    await transact(plane, (tx) => tx.leases.putLease(LEASE));
    expect(readFileSync(`${path}-wal`).length).toBeGreaterThan(0);
    expect(await plane.reap({ now: NOW, retentionS: 0 })).toBe(0);
    expect(readFileSync(`${path}-wal`).length).toBe(0);
  });

  it("remembers when the audit head was moved", async () => {
    const plane = planeAt();
    await plane.migrate();
    await plane.setAuditHead(1, "h");
    expect(peek("SELECT * FROM cp_audit_head")).toEqual([{ id: 1, seq: 1, record_hash: "h", updated_at: NOW }]);
  });
});
