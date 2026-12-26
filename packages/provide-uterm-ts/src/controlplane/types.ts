//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The records the control plane stores.
 *
 * Port of the Python modules under `provide.uterm.control.plane`.
 */

/** Which backend a deployment is running on. */
export type ControlPlaneBackend = "memory" | "sqlite";

/** What a session is doing. */
export type LifecycleState = "waiting" | "running" | "stopped" | "error" | "deleted";

/** Who may see a session. */
export type Visibility = "public" | "operator" | "private";

/** Where an approval has got to. */
export type ApprovalState = "pending" | "approved" | "rejected";

/** Engine feature flags, discovered at bootstrap. */
export interface EngineCapabilities {
  /** Whether the engine can group writes. */
  supportsTransactions: boolean;
  /** Whether it has a schema to migrate. */
  supportsMigrations: boolean;
  /** Whether a conflicting write is worth retrying. */
  supportsRetries: boolean;
}

/** The capabilities an engine has unless it says otherwise. */
export const DEFAULT_CAPABILITIES: EngineCapabilities = {
  supportsTransactions: true,
  supportsMigrations: true,
  supportsRetries: true,
};

/** How a control plane is set up. */
export interface ControlPlaneConfig {
  /** Which backend to run. */
  backend?: ControlPlaneBackend;
  /** Where the durable one stores. */
  databaseUrl?: string;
  /** What the engine can do. */
  capabilities?: EngineCapabilities;
}

/** The configuration a deployment gets by default. */
export const CONTROL_PLANE_DEFAULTS = {
  backend: "memory" as ControlPlaneBackend,
  databaseUrl: ":memory:",
};

/** A hosted session. */
export interface SessionRecord {
  sessionId: string;
  displayName: string;
  connectorType: string;
  owner?: string | undefined;
  visibility: Visibility;
  lifecycleState: LifecycleState;
  createdAt: number;
  updatedAt: number;
  deletedAt?: number | undefined;
}

/** A hijack lease. */
export interface LeaseRecord {
  sessionId: string;
  hijackId: string;
  owner: string;
  leaseExpiresAt: number;
  createdAt: number;
  deletedAt?: number | undefined;
}

/** A command held for approval. */
export interface ApprovalRecord {
  approvalId: string;
  sessionId: string;
  command: string;
  requestedBy?: string | undefined;
  state: ApprovalState;
  createdAt: number;
  resolvedAt?: number | undefined;
  resolvedBy?: string | undefined;
}

/** A token bound to one session and purpose. */
export interface SessionTokenRecord {
  sessionId: string;
  tokenKind: string;
  tokenValue: string;
  createdAt: number;
  expiresAt?: number | undefined;
  revokedAt?: number | undefined;
}

/** A token that lets a client pick a session back up. */
export interface ResumeTokenRecord {
  tokenValue: string;
  sessionId: string;
  role: string;
  createdAt: number;
  expiresAt: number;
  wasHijackOwner?: boolean;
  revokedAt?: number | undefined;
  /** Whom it was given to, as `holderOf` of the server has it. */
  holder?: string | undefined;
}

/** A remote console that a session can be attached to. */
export interface GraphicalTargetRecord {
  targetId: string;
  tenantId: string;
  displayName: string;
  protocol: string;
  width: number;
  height: number;
  createdAt: number;
  endpoint?: string | undefined;
  secret?: string | undefined;
  isSystem?: boolean;
  isStatic?: boolean;
  caSecretRef?: string | undefined;
  clientCertSecretRef?: string | undefined;
  clientKeySecretRef?: string | undefined;
  /** What only its protocol knows about. No secret. */
  config?: Record<string, unknown>;
  createdBy?: string | undefined;
  updatedBy?: string | undefined;
  updatedAt?: number | undefined;
}

/** A public SSH key and the person or program it stands for. */
export interface SshKeyRecord {
  fingerprint: string;
  publicKey: string;
  keyType: string;
  name: string;
  subjectId: string;
  tenantId?: string | undefined;
  role: string;
  createdAt: number;
  createdBy: string;
  /** When the subject last signed in in the ordinary way. */
  lastSeenAt: number;
  lastUsedAt?: number | undefined;
  /** Only a key that an admin added for somebody has one, and only such a key goes without the idle limit. */
  expiresAt?: number | undefined;
}

/** The sessions of a unit of work. */
export interface SessionStore {
  /** Store a session, replacing any earlier version. */
  upsertSession(record: SessionRecord): Promise<void>;
  getSession(sessionId: string): Promise<SessionRecord | undefined>;
  /**
   * Mark a session deleted.
   *
   * The row stays: a session that vanished would take its audit trail with
   * it, and the reaper is what eventually removes it.
   */
  markDeleted(sessionId: string, deletedAt: number): Promise<void>;
}

/** The tokens of a unit of work. */
export interface TokenStore {
  /** Store a session token, keyed by session *and* purpose. */
  putSessionToken(record: SessionTokenRecord): Promise<void>;
  getSessionToken(sessionId: string, tokenKind: string): Promise<SessionTokenRecord | undefined>;
  createResumeToken(record: ResumeTokenRecord): Promise<void>;
  /**
   * A resume token, if it is usable.
   *
   * A revoked one reads as absent rather than as revoked: every caller of
   * this is asking "may this token resume", and a revoked token may not.
   */
  getResumeToken(tokenValue: string): Promise<ResumeTokenRecord | undefined>;
  /** Withdraw a resume token, keeping the row for the reaper. */
  revokeResumeToken(tokenValue: string, revokedAt: number): Promise<void>;
}

/** The approvals of a unit of work. */
export interface ApprovalStore {
  /** Store an approval, replacing any earlier version. */
  putApproval(record: ApprovalRecord): Promise<void>;
  getApproval(approvalId: string): Promise<ApprovalRecord | undefined>;
  /** Everything still waiting, oldest first and then by id. */
  listPending(): Promise<ApprovalRecord[]>;
}

/** The leases of a unit of work. */
export interface LeaseStore {
  /** Store a lease, replacing any earlier one for that session. */
  putLease(record: LeaseRecord): Promise<void>;
  getLease(sessionId: string): Promise<LeaseRecord | undefined>;
  /** Drop the lease on a session. Nothing to do if there was none. */
  clearLease(sessionId: string): Promise<void>;
}

/** The graphical targets of a unit of work. */
export interface GraphicalTargetStore {
  putTarget(record: GraphicalTargetRecord): Promise<void>;
  getTarget(targetId: string): Promise<GraphicalTargetRecord | undefined>;
  /** Drop a target. Nothing to do if there was none. */
  deleteTarget(targetId: string): Promise<void>;
}

/** Whose SSH keys are meant: those of one tenant, or of nobody's, and of one person if it says so. */
export interface SshKeyOwner {
  tenantId: string | undefined;
  subjectId?: string;
}

/** The registered SSH keys of a unit of work. */
export interface SshKeyStore {
  /** Store a key; false if its fingerprint is taken. */
  addSshKey(record: SshKeyRecord): Promise<boolean>;
  /** Store the role and the times of a key that is there; nothing else of it ever changes. */
  updateSshKey(record: Pick<SshKeyRecord, "fingerprint" | "role" | "lastSeenAt" | "lastUsedAt">): Promise<void>;
  getSshKey(fingerprint: string): Promise<SshKeyRecord | undefined>;
  /** The keys of `owner`, or everybody's, the oldest first and then by fingerprint. */
  listSshKeys(owner?: SshKeyOwner): Promise<SshKeyRecord[]>;
  countSshKeys(): Promise<number>;
  /** Drop a key; false if there was none. */
  deleteSshKey(fingerprint: string): Promise<boolean>;
}

/** One unit of work: what is written through it is stored by {@link commit}, all of it or nothing. */
export interface Transaction {
  readonly sessions: SessionStore;
  readonly tokens: TokenStore;
  readonly approvals: ApprovalStore;
  readonly leases: LeaseStore;
  readonly graphicalTargets: GraphicalTargetStore;
  readonly sshKeys: SshKeyStore;
  /** Whether it has been committed or rolled back. Either is then a no-op. */
  readonly closed: boolean;
  commit(): Promise<void>;
  rollback(): Promise<void>;
}

/** What every backend offers, whichever one a deployment is on. */
export interface ControlPlane {
  readonly backend: ControlPlaneBackend;
  /** What this engine can do. */
  readonly capabilities: EngineCapabilities;
  /** Release it, for good. */
  close(): Promise<void>;
  /** Open it, and bring its schema up to date. */
  migrate(): Promise<void>;
  /** Start a unit of work. Another one may have to wait until it has ended. */
  begin(): Promise<Transaction>;
  /** Drop rows older than the cutoff, returning how many went. */
  reap(options: { now: number; retentionS: number }): Promise<number>;
  /** The audit chain's head, if one has been recorded. */
  getAuditHead(): Promise<[number, string] | undefined>;
  /**
   * Move the audit head forward.
   *
   * A sequence that is not higher is a no-op — that is the anti-rollback
   * guard, and without it a replayed older head would be accepted as an
   * update.
   */
  setAuditHead(seq: number, recordHash: string): Promise<void>;
}

/**
 * Do `work` as one unit: what it wrote is stored if it returns, and nothing of it if it throws.
 */
export async function transact<T>(plane: ControlPlane, work: (tx: Transaction) => Promise<T>): Promise<T> {
  const tx = await plane.begin();
  try {
    const result = await work(tx);
    await tx.commit();
    return result;
  } finally {
    // Of what was committed there is nothing to take back.
    await tx.rollback();
  }
}
