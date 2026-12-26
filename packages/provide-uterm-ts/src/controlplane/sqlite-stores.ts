//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The stores of one SQLite transaction.
 *
 * Port of the stores under `provide.uterm.control.plane.sqlite`, over one
 * description of each table: which column holds which field, and as what.
 */

import type { DatabaseSync, SQLInputValue, SQLOutputValue } from "node:sqlite";
import { ControlPlaneError } from "./errors.ts";
import type {
  ApprovalRecord,
  ApprovalStore,
  GraphicalTargetRecord,
  GraphicalTargetStore,
  LeaseRecord,
  LeaseStore,
  ResumeTokenRecord,
  SessionRecord,
  SessionStore,
  SessionTokenRecord,
  SshKeyOwner,
  SshKeyRecord,
  SshKeyStore,
  TokenStore,
} from "./types.ts";

/** How a field is written into its column: a flag is 0 or 1, and a document is JSON. */
type Kind = "string" | "number" | "flag" | "json";

type Row = Record<string, SQLOutputValue>;

const snake = (field: string): string => field.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`);

/** One table, whose rows are records of the type `R`. */
class Table<R extends object> {
  readonly #database: DatabaseSync;
  readonly #name: string;
  readonly #kinds: readonly (readonly [field: string, column: string, kind: Kind])[];
  readonly #insert: string;
  readonly #replace: string;

  /** @param keys Which columns name a row. */
  constructor(database: DatabaseSync, name: string, keys: string, kinds: { readonly [F in keyof R]-?: Kind }) {
    this.#database = database;
    this.#name = name;
    this.#kinds = Object.entries<Kind>(kinds).map(([field, kind]) => [field, snake(field), kind]);
    const columns = this.#kinds.map(([, column]) => column);
    this.#insert = `INSERT INTO ${name}(${columns}) VALUES(${columns.map(() => "?")}) ON CONFLICT(${keys}) DO`;
    this.#replace = `UPDATE SET ${columns.map((column) => `${column} = excluded.${column}`)}`;
  }

  /** Write `record`, in place of the one it names if there is one. */
  put(record: R): void {
    this.#database.prepare(`${this.#insert} ${this.#replace}`).run(...this.#values(record));
  }

  /** Write `record`; false if there is one of that name. */
  add(record: R): boolean {
    return this.#database.prepare(`${this.#insert} NOTHING`).run(...this.#values(record)).changes === 1;
  }

  /** The records that `clause` picks. */
  select(clause: string, ...values: readonly SQLInputValue[]): R[] {
    const statement = this.#database.prepare(`SELECT * FROM ${this.#name} ${clause}`);
    return statement.all(...values).map((row) => this.#record(row));
  }

  /** How many rows `UPDATE ... SET` or `DELETE FROM ...` has changed. */
  change(statement: string, ...values: readonly SQLInputValue[]): number {
    return Number(this.#database.prepare(statement).run(...values).changes);
  }

  #values(record: R): SQLInputValue[] {
    return this.#kinds.map(([field, , kind]) => {
      const value = (record as Record<string, unknown>)[field];
      if (kind === "flag") {
        return Number(value ?? false);
      }
      return kind === "json" ? JSON.stringify(value ?? {}) : ((value ?? null) as SQLInputValue);
    });
  }

  /**
   * The record in `row`.
   *
   * @throws {ControlPlaneError} If a column holds something else than it should:
   *   the file may have been written by another program.
   */
  #record(row: Row): R {
    const record: Record<string, unknown> = {};
    for (const [field, column, kind] of this.#kinds) {
      const value = row[column];
      if (value === null) {
        continue;
      }
      if (typeof value !== (kind === "flag" ? "number" : kind === "json" ? "string" : kind)) {
        throw new ControlPlaneError(`${this.#name}.${column} holds no ${kind}`);
      }
      record[field] = kind === "flag" ? value !== 0 : kind === "json" ? JSON.parse(value as string) : value;
    }
    return record as R;
  }
}

/** Sessions, in `cp_sessions`. */
export class SqliteSessionStore implements SessionStore {
  readonly #table: Table<SessionRecord>;

  constructor(database: DatabaseSync) {
    this.#table = new Table<SessionRecord>(database, "cp_sessions", "session_id", {
      sessionId: "string",
      displayName: "string",
      connectorType: "string",
      owner: "string",
      visibility: "string",
      lifecycleState: "string",
      createdAt: "number",
      updatedAt: "number",
      deletedAt: "number",
    });
  }

  async upsertSession(record: SessionRecord): Promise<void> {
    this.#table.put(record);
  }

  async getSession(sessionId: string): Promise<SessionRecord | undefined> {
    return this.#table.select("WHERE session_id = ?", sessionId)[0];
  }

  async markDeleted(sessionId: string, deletedAt: number): Promise<void> {
    this.#table.change(
      "UPDATE cp_sessions SET lifecycle_state = 'deleted', deleted_at = ?1, updated_at = ?1 WHERE session_id = ?2",
      deletedAt,
      sessionId,
    );
  }
}

/** Tokens, in `cp_session_tokens` and `cp_resume_tokens`. */
export class SqliteTokenStore implements TokenStore {
  readonly #session: Table<SessionTokenRecord>;
  readonly #resume: Table<ResumeTokenRecord>;

  constructor(database: DatabaseSync) {
    this.#session = new Table<SessionTokenRecord>(database, "cp_session_tokens", "session_id, token_kind", {
      sessionId: "string",
      tokenKind: "string",
      tokenValue: "string",
      createdAt: "number",
      expiresAt: "number",
      revokedAt: "number",
    });
    this.#resume = new Table<ResumeTokenRecord>(database, "cp_resume_tokens", "token_value", {
      tokenValue: "string",
      sessionId: "string",
      role: "string",
      createdAt: "number",
      expiresAt: "number",
      wasHijackOwner: "flag",
      revokedAt: "number",
      holder: "string",
    });
  }

  async putSessionToken(record: SessionTokenRecord): Promise<void> {
    this.#session.put(record);
  }

  async getSessionToken(sessionId: string, tokenKind: string): Promise<SessionTokenRecord | undefined> {
    return this.#session.select("WHERE session_id = ? AND token_kind = ?", sessionId, tokenKind)[0];
  }

  async createResumeToken(record: ResumeTokenRecord): Promise<void> {
    this.#resume.put(record);
  }

  async getResumeToken(tokenValue: string): Promise<ResumeTokenRecord | undefined> {
    return this.#resume.select("WHERE token_value = ? AND revoked_at IS NULL", tokenValue)[0];
  }

  async revokeResumeToken(tokenValue: string, revokedAt: number): Promise<void> {
    this.#resume.change("UPDATE cp_resume_tokens SET revoked_at = ? WHERE token_value = ?", revokedAt, tokenValue);
  }
}

/** Approvals, in `cp_approvals`. */
export class SqliteApprovalStore implements ApprovalStore {
  readonly #table: Table<ApprovalRecord>;

  constructor(database: DatabaseSync) {
    this.#table = new Table<ApprovalRecord>(database, "cp_approvals", "approval_id", {
      approvalId: "string",
      sessionId: "string",
      command: "string",
      requestedBy: "string",
      state: "string",
      createdAt: "number",
      resolvedAt: "number",
      resolvedBy: "string",
    });
  }

  async putApproval(record: ApprovalRecord): Promise<void> {
    this.#table.put(record);
  }

  async getApproval(approvalId: string): Promise<ApprovalRecord | undefined> {
    return this.#table.select("WHERE approval_id = ?", approvalId)[0];
  }

  async listPending(): Promise<ApprovalRecord[]> {
    return this.#table.select("WHERE state = 'pending' ORDER BY created_at, approval_id");
  }
}

/** Leases, in `cp_leases`. */
export class SqliteLeaseStore implements LeaseStore {
  readonly #table: Table<LeaseRecord>;
  readonly #now: () => number;

  constructor(database: DatabaseSync, now: () => number) {
    this.#now = now;
    this.#table = new Table<LeaseRecord>(database, "cp_leases", "session_id", {
      sessionId: "string",
      hijackId: "string",
      owner: "string",
      leaseExpiresAt: "number",
      createdAt: "number",
      deletedAt: "number",
    });
  }

  async putLease(record: LeaseRecord): Promise<void> {
    this.#table.put(record);
  }

  async getLease(sessionId: string): Promise<LeaseRecord | undefined> {
    return this.#table.select("WHERE session_id = ? AND deleted_at IS NULL", sessionId)[0];
  }

  /** The row stays until the reaper takes it. */
  async clearLease(sessionId: string): Promise<void> {
    this.#table.change("UPDATE cp_leases SET deleted_at = ? WHERE session_id = ?", this.#now(), sessionId);
  }
}

/** Graphical targets, in `cp_graphical_targets`. */
export class SqliteGraphicalTargetStore implements GraphicalTargetStore {
  readonly #table: Table<GraphicalTargetRecord>;

  constructor(database: DatabaseSync) {
    this.#table = new Table<GraphicalTargetRecord>(database, "cp_graphical_targets", "target_id", {
      targetId: "string",
      tenantId: "string",
      displayName: "string",
      protocol: "string",
      endpoint: "string",
      secret: "string", // pragma: allowlist secret
      width: "number",
      height: "number",
      isSystem: "flag",
      isStatic: "flag",
      caSecretRef: "string", // pragma: allowlist secret
      clientCertSecretRef: "string", // pragma: allowlist secret
      clientKeySecretRef: "string", // pragma: allowlist secret
      config: "json",
      createdBy: "string",
      createdAt: "number",
      updatedBy: "string",
      updatedAt: "number",
    });
  }

  async putTarget(record: GraphicalTargetRecord): Promise<void> {
    this.#table.put(record);
  }

  async getTarget(targetId: string): Promise<GraphicalTargetRecord | undefined> {
    return this.#table.select("WHERE target_id = ?", targetId)[0];
  }

  async deleteTarget(targetId: string): Promise<void> {
    this.#table.change("DELETE FROM cp_graphical_targets WHERE target_id = ?", targetId);
  }
}

/** Registered SSH keys, in `cp_ssh_keys`. */
export class SqliteSshKeyStore implements SshKeyStore {
  readonly #database: DatabaseSync;
  readonly #table: Table<SshKeyRecord>;

  constructor(database: DatabaseSync) {
    this.#database = database;
    this.#table = new Table<SshKeyRecord>(database, "cp_ssh_keys", "fingerprint", {
      fingerprint: "string",
      publicKey: "string",
      keyType: "string",
      name: "string",
      subjectId: "string",
      tenantId: "string",
      role: "string",
      createdAt: "number",
      createdBy: "string",
      lastSeenAt: "number",
      lastUsedAt: "number",
      expiresAt: "number",
    });
  }

  async addSshKey(record: SshKeyRecord): Promise<boolean> {
    return this.#table.add(record);
  }

  async updateSshKey({
    fingerprint,
    role,
    lastSeenAt,
    lastUsedAt,
  }: Pick<SshKeyRecord, "fingerprint" | "role" | "lastSeenAt" | "lastUsedAt">): Promise<void> {
    this.#table.change(
      "UPDATE cp_ssh_keys SET role = ?, last_seen_at = ?, last_used_at = ? WHERE fingerprint = ?",
      role,
      lastSeenAt,
      lastUsedAt ?? null,
      fingerprint,
    );
  }

  async getSshKey(fingerprint: string): Promise<SshKeyRecord | undefined> {
    return this.#table.select("WHERE fingerprint = ?", fingerprint)[0];
  }

  async listSshKeys(owner?: SshKeyOwner): Promise<SshKeyRecord[]> {
    const order = "ORDER BY created_at, fingerprint";
    if (owner === undefined) {
      return this.#table.select(order);
    }
    // `IS` and not `=`: no tenant equals no tenant.
    return this.#table.select(
      `WHERE tenant_id IS ?1 AND (?2 IS NULL OR subject_id = ?2) ${order}`,
      owner.tenantId ?? null,
      owner.subjectId ?? null,
    );
  }

  async countSshKeys(): Promise<number> {
    return (this.#database.prepare("SELECT COUNT(*) AS count FROM cp_ssh_keys").get() as { count: number }).count;
  }

  async deleteSshKey(fingerprint: string): Promise<boolean> {
    return this.#table.change("DELETE FROM cp_ssh_keys WHERE fingerprint = ?", fingerprint) === 1;
  }
}
