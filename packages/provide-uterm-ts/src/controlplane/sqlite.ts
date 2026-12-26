//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The control plane in a SQLite database: what it holds is there after a restart.
 *
 * Port of the Python package `provide.uterm.control.plane.sqlite`. There is one
 * connection, so one unit of work at a time, and the next one waits its turn.
 */

import { closeSync, mkdirSync, openSync } from "node:fs";
import { homedir } from "node:os";
import { dirname } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";
import { keepPrivate } from "../file-io/index.ts";
import { ControlPlaneConnectionError } from "./errors.ts";
import { MIGRATIONS } from "./sqlite-schema.ts";
import {
  SqliteApprovalStore,
  SqliteGraphicalTargetStore,
  SqliteLeaseStore,
  SqliteSessionStore,
  SqliteSshKeyStore,
  SqliteTokenStore,
} from "./sqlite-stores.ts";
import { databasePath, IN_MEMORY } from "./sqlite-url.ts";
import {
  CONTROL_PLANE_DEFAULTS,
  type ControlPlane,
  type ControlPlaneConfig,
  DEFAULT_CAPABILITIES,
  type EngineCapabilities,
  type Transaction,
  transact,
} from "./types.ts";

/** How long another process that writes to the database is waited for, in milliseconds. */
const BUSY_TIMEOUT_MS = 5000;
/** How often it is looked whether that process is done. */
const BUSY_POLL_MS = 25;
/**
 * The longest value that is read or written, in bytes: a row that something
 * else wrote does not make this process allocate more.
 */
const MAX_VALUE_BYTES = 16 * 1024 * 1024;

/** What SQLite says when another process has the database locked. */
const SQLITE_BUSY = 5;

/** What {@link SqliteControlPlane.reap} drops, each of what is older than `?1`. */
const REAPED: readonly string[] = [
  "cp_resume_tokens WHERE revoked_at < ?1 OR expires_at < ?1",
  "cp_session_tokens WHERE revoked_at < ?1 OR expires_at < ?1",
  "cp_sessions WHERE deleted_at < ?1",
  "cp_leases WHERE deleted_at < ?1 OR lease_expires_at < ?1",
  "cp_approvals WHERE resolved_at < ?1",
];

/** One unit of work on the one connection. */
class SqliteTransaction implements Transaction {
  readonly sessions: SqliteSessionStore;
  readonly tokens: SqliteTokenStore;
  readonly approvals: SqliteApprovalStore;
  readonly leases: SqliteLeaseStore;
  readonly graphicalTargets: SqliteGraphicalTargetStore;
  readonly sshKeys: SqliteSshKeyStore;
  readonly #database: DatabaseSync;
  readonly #done: () => void;
  #closed = false;

  /** @param done Lets the next one begin. */
  constructor(database: DatabaseSync, now: () => number, done: () => void) {
    this.#database = database;
    this.#done = done;
    this.sessions = new SqliteSessionStore(database);
    this.tokens = new SqliteTokenStore(database);
    this.approvals = new SqliteApprovalStore(database);
    this.leases = new SqliteLeaseStore(database, now);
    this.graphicalTargets = new SqliteGraphicalTargetStore(database);
    this.sshKeys = new SqliteSshKeyStore(database);
  }

  get closed(): boolean {
    return this.#closed;
  }

  async commit(): Promise<void> {
    this.#end("COMMIT");
  }

  async rollback(): Promise<void> {
    this.#end("ROLLBACK");
  }

  #end(statement: "COMMIT" | "ROLLBACK"): void {
    if (this.#closed) {
      return;
    }
    this.#closed = true;
    try {
      this.#database.exec(statement);
    } finally {
      // A commit that failed leaves the unit of work open, and SQLite ends one
      // by itself after some errors.
      if (this.#database.isTransaction) {
        this.#database.exec("ROLLBACK");
      }
      this.#done();
    }
  }
}

/** A control plane that stores into a SQLite database. */
export class SqliteControlPlane implements ControlPlane {
  readonly backend = "sqlite";
  readonly capabilities: EngineCapabilities;
  readonly #url: string;
  readonly #now: () => number;
  #database: DatabaseSync | undefined;
  #closed = false;
  /** Settles when the unit of work that began last has ended. */
  #last: Promise<void> = Promise.resolve();

  constructor(config: ControlPlaneConfig = {}, now: () => number = () => Date.now() / 1000) {
    this.capabilities = config.capabilities ?? DEFAULT_CAPABILITIES;
    this.#url = config.databaseUrl ?? CONTROL_PLANE_DEFAULTS.databaseUrl;
    this.#now = now;
  }

  async close(): Promise<void> {
    await this.#alone(async () => {
      this.#database?.close();
      this.#database = undefined;
      this.#closed = true;
    });
  }

  /** @throws {ControlPlaneConnectionError} If the database cannot be opened or brought up to date. */
  async migrate(): Promise<void> {
    await this.#alone(async () => {
      const database = this.#open();
      const now = this.#now();
      try {
        await beginImmediate(database);
        const [{ version }] = database
          .prepare("SELECT MAX(version) AS version FROM cp_schema_version")
          .all() as unknown as [{ version: number | null }];
        for (const [index, statements] of MIGRATIONS.entries()) {
          if (index >= (version ?? 0)) {
            database.exec(statements);
            database.prepare("INSERT INTO cp_schema_version(version, applied_at) VALUES(?, ?)").run(index + 1, now);
          }
        }
        database.exec("COMMIT");
      } catch (error) {
        if (database.isTransaction) {
          database.exec("ROLLBACK");
        }
        throw new ControlPlaneConnectionError(`failed to apply control-plane migration: ${(error as Error).message}`);
      }
    });
  }

  async begin(): Promise<Transaction> {
    const done = await this.#turn();
    try {
      const database = this.#open();
      await beginImmediate(database);
      return new SqliteTransaction(database, this.#now, done);
    } catch (error) {
      done();
      throw error;
    }
  }

  async reap({ now, retentionS }: { now: number; retentionS: number }): Promise<number> {
    const cutoff = now - retentionS;
    let reaped = 0;
    await transact(this, async () => {
      for (const rows of REAPED) {
        reaped += Number(this.#open().prepare(`DELETE FROM ${rows}`).run(cutoff).changes);
      }
    });
    // Or the log beside the database would only ever grow. If somebody reads
    // from it now, it is for the next time.
    await this.#alone(async () => this.#open().exec("PRAGMA wal_checkpoint(TRUNCATE)"));
    return reaped;
  }

  async getAuditHead(): Promise<[number, string] | undefined> {
    return this.#alone(async () => {
      const row = this.#open().prepare("SELECT seq, record_hash FROM cp_audit_head WHERE id = 1").get();
      return row === undefined ? undefined : [Number(row.seq), String(row.record_hash)];
    });
  }

  async setAuditHead(seq: number, recordHash: string): Promise<void> {
    await transact(this, async () => {
      this.#open()
        .prepare(
          "INSERT INTO cp_audit_head(id, seq, record_hash, updated_at) VALUES (1, ?, ?, ?) " +
            "ON CONFLICT(id) DO UPDATE SET " +
            "seq = excluded.seq, record_hash = excluded.record_hash, updated_at = excluded.updated_at " +
            "WHERE excluded.seq > cp_audit_head.seq",
        )
        .run(seq, recordHash, this.#now());
    });
  }

  /** Wait until nobody uses the connection; what is returned lets the next one have it. */
  async #turn(): Promise<() => void> {
    const before = this.#last;
    // Assigned before the constructor returns: the executor runs at once.
    let done!: () => void;
    this.#last = new Promise((resolve) => {
      done = resolve;
    });
    await before;
    return done;
  }

  async #alone<T>(work: () => Promise<T>): Promise<T> {
    const done = await this.#turn();
    try {
      return await work();
    } finally {
      done();
    }
  }

  #open(): DatabaseSync {
    if (this.#closed) {
      throw new ControlPlaneConnectionError("the control plane is closed");
    }
    this.#database ??= connect(this.#url);
    return this.#database;
  }
}

/** Begin to write. Another process that does is waited for without holding this one up. */
async function beginImmediate(database: DatabaseSync): Promise<void> {
  const giveUpAt = performance.now() + BUSY_TIMEOUT_MS;
  for (;;) {
    try {
      database.exec("BEGIN IMMEDIATE");
      return;
    } catch (error) {
      if ((error as { errcode?: number }).errcode !== SQLITE_BUSY || performance.now() >= giveUpAt) {
        throw error;
      }
    }
    await sleep(BUSY_POLL_MS);
  }
}

/**
 * Open the database at `url`, and make it if there is none.
 *
 * @throws {ControlPlaneConnectionError} If it does not open or is not one of
 *   this program or an older one. It does not name the file.
 */
function connect(url: string): DatabaseSync {
  const path = databasePath(url).replace(/^~(?=\/|$)/, homedir());
  let database: DatabaseSync | undefined;
  try {
    if (path !== IN_MEMORY) {
      mkdirSync(dirname(path), { recursive: true });
      // It holds tokens, so it is nobody else's. The files beside it are made
      // with the mode it has, but some may be there from before.
      closeSync(openSync(path, "a", 0o600));
      for (const beside of ["", "-wal", "-shm"]) {
        keepPrivate(`${path}${beside}`);
      }
    }
    // Nothing that waits for a lock may hold this process up, but here, where
    // it has just started.
    database = new DatabaseSync(path, {
      timeout: BUSY_TIMEOUT_MS,
      defensive: true,
      limits: { length: MAX_VALUE_BYTES },
    });
    // The file may have been written by somebody else: nothing in its schema
    // runs a function that does more than compute.
    database.exec("PRAGMA trusted_schema=OFF");
    database.exec("PRAGMA journal_mode=WAL");
    database.exec(
      "CREATE TABLE IF NOT EXISTS cp_schema_version (version INTEGER PRIMARY KEY, applied_at REAL NOT NULL)",
    );
    const { version } = database.prepare("SELECT MAX(version) AS version FROM cp_schema_version").get() as {
      version: number | null;
    };
    if (version !== null && version > MIGRATIONS.length) {
      throw new Error(`its schema is version ${version}, and this program knows ${MIGRATIONS.length}`);
    }
    database.exec("PRAGMA busy_timeout=0");
    return database;
  } catch (error) {
    database?.close();
    throw new ControlPlaneConnectionError(
      `failed to initialize sqlite control-plane connection: ${reasonOf(error as NodeJS.ErrnoException)}`,
    );
  }
}

/** Why, without the path, which a message of the file system holds. */
function reasonOf(error: NodeJS.ErrnoException): string {
  return error.syscall === undefined ? error.message : String(error.code);
}
