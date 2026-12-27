//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where the server writes down who did what: its own log, and the audit chain
 * of `audit.chain_file` when there is one.
 *
 * Port of `audit_event` of the Python module `provide.uterm.server.audit`, and of
 * `resume_audit_chain` and `checkpoint_audit_head`, which look after the chain.
 */

import { AuditChain, type AuditEvent, type AuditHead } from "../audit/index.ts";
import { legibleFingerprints } from "../sshlogin/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { every } from "./background.ts";
import type { BackgroundService, ServerFeature } from "./feature.ts";

/** Where the head of the chain is kept, apart from the chain itself. */
export interface AuditHeadStore {
  getAuditHead(): Promise<AuditHead | undefined>;
  setAuditHead(seq: number, recordHash: string): Promise<void>;
}

/** How a server keeps its audit chain. */
export interface AuditChainSettings {
  /** The file: `audit.chain_file`. */
  path: string;
  /** What remembers its head from one run to the next, so that a log cut short is noticed. */
  heads: AuditHeadStore;
  /** How often the head is remembered: `control_plane.reap_interval_s`. */
  checkpointEveryS: number;
}

/** What the server writes down. */
export class AuditLog {
  readonly #logger: Logger;
  readonly #now: (() => number) | undefined;
  #chain: AuditChain | undefined;

  constructor(logger: Logger = getLogger("provide.uterm.server.audit"), now?: () => number) {
    this.#logger = logger;
    this.#now = now;
  }

  /** Write down what somebody did. Never fails: what was asked for has happened by now. */
  record(event: AuditEvent): void {
    const { action, principal = "", tenantId = null, sourceIp = "", detail = {} } = event;
    const session = { session_id: event.sessionId ?? "", session_tenant_id: event.sessionTenantId ?? null };
    // Keep the original record in the chain. Exception messages and torn records can quote user data.
    const said = Object.entries(detail)
      .filter(([name]) => name !== "error" && name !== "text")
      .map(([name, value]) => [name, typeof value === "string" ? legibleFingerprints(value) : value]);
    this.#logger.info(
      { action, principal, tenant_id: tenantId, ...session, source_ip: sourceIp, detail: Object.fromEntries(said) },
      "audit_event",
    );
    try {
      this.#chain?.append(event);
    } catch (error) {
      this.#logger.warn({ action, error: diagnosticCode(error) }, "audit_chain_append_failed");
    }
  }

  /**
   * Go on with the chain the last run left.
   *
   * One that was tampered with raises an alarm and is written on: refusing to
   * start would let whoever damaged it stop the server.
   *
   * @throws {Error} When the file is there and cannot be read.
   */
  async resume({ path, heads }: AuditChainSettings): Promise<void> {
    const { chain, alarm, ahead, torn } = AuditChain.resume(path, await heads.getAuditHead(), { now: this.#now });
    if (alarm !== undefined) {
      const detail = { reason: alarm.reason, first_bad_seq: alarm.first_bad_seq ?? null };
      this.#logger.error(detail, "audit_chain_integrity_alarm");
      this.record({ action: "audit.chain_integrity_alarm", detail });
    }
    if (ahead > 0) {
      // No proof of a crash: whoever can write the file can append to it too.
      this.#logger.warn({ ahead, head_seq: chain.head[0] }, "audit_chain_ahead_of_checkpoint");
    }
    this.#chain = chain;
    if (torn !== undefined) {
      this.#logger.warn({ bytes: torn.length }, "audit_chain_torn_record_cut");
      this.record({ action: "audit.torn_record_cut", detail: { text: new TextDecoder().decode(torn) } });
    }
  }

  /** Remember how far the chain goes. */
  async checkpoint(heads: AuditHeadStore): Promise<void> {
    if (this.#chain !== undefined) {
      await heads.setAuditHead(...this.#chain.head);
    }
  }
}

/** Keeps the chain for as long as the server runs. */
const chain: BackgroundService = async (app) => {
  const { auditChain: settings, audit } = app;
  if (settings === undefined) {
    return async () => {};
  }
  await audit.resume(settings);
  const checkpoint = () => audit.checkpoint(settings.heads);
  await checkpoint();
  const stop = every("audit_head_checkpoint", settings.checkpointEveryS, checkpoint)(app);
  return async () => {
    await stop();
    await checkpoint();
  };
};

/** The audit chain. */
export const AUDIT_CHAIN: ServerFeature = { services: [chain] };
