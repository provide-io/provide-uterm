//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Letting a person in who comes through an SSH gateway, and out again.
 *
 * The gateway's pass says which key was used; who that is, and what they may do,
 * is looked up here. The design is `docs/ard-ssh-gateway-login.md`. Port of the
 * Python module `provide.uterm.server.gateway_login`.
 */

import type { SshKeyRecord } from "../controlplane/index.ts";
import { TokenBucket } from "../ratelimit/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type GatewayConfig, loadGatewayKey } from "../serverconfig/index.ts";
import {
  type GatewayPass,
  type PassBearer,
  type PassDoor,
  type PassRefusedError,
  PassVerifier,
  passAudience,
} from "../sshlogin/index.ts";
import type { Logger } from "../telemetry/index.ts";
import type { AuditLog } from "./audit-log.ts";
import { SESSION_IN_PATH } from "./route-binding.ts";
import { type KeyEnd, lowerRole, type SshKeys } from "./ssh-keys.ts";
import { CHANGED, Patience, type Visit } from "./withdrawal.ts";

/** How many times a second each gateway may ask. */
export const LOOKUPS_PER_S = 100;

/** What the person at the other end is told when their connection ends. */
const ENDED = {
  unknown_key: "this SSH key was removed",
  expired_key: "this SSH key has expired",
  idle_key: "sign in to the web page to use this SSH key again",
  role_changed: "your role has changed: connect again",
  unchecked: "this SSH key cannot be checked at the moment",
} as const satisfies Record<KeyEnd | "role_changed" | "unchecked", string>;

/** The door a request is at. */
export interface Door {
  door: PassDoor;
  /** The session behind it, where there is one. */
  sessionId: string | null;
}

/** A request that carries a pass. */
export interface Knock extends Pick<PassBearer, "authorization" | "otherCredentials"> {
  /** The door it knocks at, if it is at one. */
  at: Door | undefined;
  /** Who sent it: the gateway, or whatever is in front of this server. */
  peer: string;
}

/** Nothing is opened. Whoever asked is told no more than the status. */
export class KnockRefusedError extends Error {
  readonly status: 401 | 429;

  constructor(status: 401 | 429) {
    super(`refused with ${status}`);
    this.status = status;
  }
}

/** The terminal of one session. */
const TERMINAL = new RegExp(`^/ws/browser/(${SESSION_IN_PATH.source.slice(1, -1)})/term$`, "u");

/** The door at `path`, if there is one. `method` is `WS` for an upgrade. */
export function doorOf(method: string, path: string): Door | undefined {
  if (method === "WS") {
    const sessionId = TERMINAL.exec(path)?.[1];
    return sessionId === undefined ? undefined : { door: "open", sessionId };
  }
  const doors: Readonly<Record<string, PassDoor>> = {
    "POST /api/gateway/key": "key",
    "GET /api/gateway/sessions": "sessions",
  };
  const door = doors[`${method} ${path}`];
  return door && { door, sessionId: null };
}

/** A person who came in through a gateway. */
export interface GatewayLogin {
  said: GatewayPass;
  record: SshKeyRecord;
  role: string;
}

/** Who somebody is that came in through a gateway. */
export function gatewayPrincipal({ said, record, role }: GatewayLogin): ServerPrincipal {
  return {
    subject_id: record.subjectId,
    tenant_id: record.tenantId ?? null,
    roles: new Set([role]),
    scopes: new Set(["*"]),
    claims: { gateway: said.gateway, ssh_key: record.fingerprint },
    admin_session_scope: null,
    gateway: said.gateway,
  };
}

/** What the logins of a server are held against. */
export interface GatewayLoginOptions {
  gateways: readonly GatewayConfig[];
  /** Where this server is, as its operator wrote it out. */
  publicBaseUrl: string;
  clockSkewS: number;
  keys: SshKeys;
  audit: AuditLog;
  logger: Logger;
  /** Wall-clock seconds. */
  now: () => number;
  /** Seconds of a clock that nobody sets. */
  monotonic: () => number;
  /** Whose a session is. */
  tenantOf: (sessionId: string) => string | null;
}

/** The people who come through the configured gateways. */
export class GatewayLogins {
  readonly keys: SshKeys;
  readonly #options: GatewayLoginOptions;
  readonly #verifier: PassVerifier;
  readonly #mayBringAdmins: ReadonlySet<string>;
  /** What was opened by each. */
  readonly #open = new Map<GatewayLogin, Visit>();

  readonly #monotonic: () => number;
  readonly #patience: Patience;
  #askAgainAt = Number.NEGATIVE_INFINITY;

  constructor(options: GatewayLoginOptions) {
    const { gateways, now } = options;
    this.keys = options.keys;
    this.#options = options;
    this.#monotonic = options.monotonic;
    this.#patience = new Patience(options.monotonic);
    this.#mayBringAdmins = new Set(gateways.filter((one) => one.allow_admin === true).map(({ id }) => id));
    const budgets = new Map(gateways.map(({ id }) => [id, new TokenBucket(LOOKUPS_PER_S)]));
    this.#verifier = new PassVerifier({
      gateways: new Map(gateways.map(({ id, public_key }) => [id, loadGatewayKey(public_key)])),
      audience: passAudience(options.publicBaseUrl),
      clockSkewS: options.clockSkewS,
      startedAt: now(),
      allow: (gateway) => (budgets.get(gateway) as TokenBucket).allow(),
    });
  }

  /**
   * Who knocks; nobody at the door `key` for a key that opens nothing.
   *
   * @throws {KnockRefusedError} For anything else that is refused, after it was
   *   written to the audit trail why.
   */
  async admit(knock: Knock): Promise<GatewayLogin | null> {
    const said = this.#verified(knock);
    const { record, refused } = await this.keys.lookUp(said.fingerprint, said.door === "open");
    if (record === undefined || refused !== undefined) {
      this.#write("gateway.refused", said, record, knock.peer, { reason: refused });
      if (said.door === "key") {
        return null;
      }
      throw new KnockRefusedError(401);
    }
    const login = { said, record, role: this.#role(said.gateway, record) };
    if (said.door !== "key") {
      this.#write("gateway.login", said, record, knock.peer, { role: login.role });
    }
    return login;
  }

  #verified({ at, peer, ...sent }: Knock): GatewayPass {
    if (at === undefined) {
      // Not even read: whatever it says, it opens nothing here.
      this.#write("gateway.refused", undefined, undefined, peer, { reason: "no_door" });
      throw new KnockRefusedError(401);
    }
    try {
      return this.#verifier.verify({ ...sent, ...at, now: this.#options.now() });
    } catch (error) {
      const { reason, refused } = error as PassRefusedError;
      this.#write("gateway.refused", refused, undefined, peer, { reason });
      throw new KnockRefusedError(reason === "rate" ? 429 : 401);
    }
  }

  #role(gateway: string, { role }: SshKeyRecord): string {
    return this.#mayBringAdmins.has(gateway) ? role : lowerRole(role, "operator");
  }

  /** Write `action` down. What was `said` was signed by its gateway, or it is nothing. */
  #write(
    action: string,
    said: GatewayPass | undefined,
    record: SshKeyRecord | undefined,
    sourceIp: string,
    detail: Readonly<Record<string, unknown>>,
  ): void {
    const sessionId = said?.sessionId ?? "";
    this.#options.audit.record({
      action,
      principal: record?.subjectId ?? "",
      tenantId: record?.tenantId ?? null,
      sessionId,
      sessionTenantId: this.#options.tenantOf(sessionId),
      sourceIp,
      detail: said
        ? { ...detail, gateway: said.gateway, fingerprint: said.fingerprint, address: said.address, act: said.door }
        : detail,
    });
  }

  /** Watch the key of `login`, by which `visit` was opened, until that is over. */
  opened(login: GatewayLogin, visit: Visit): void {
    this.#open.set(login, visit);
    visit.whenOver.push(() => this.#open.delete(login));
  }

  /**
   * End what was opened with keys that would not open it now, every time this is called.
   *
   * Keys that cannot be looked up have not ended, but not for ever: they are
   * looked up less and less often, and after some minutes everything ends.
   */
  async keepRechecking(): Promise<void> {
    const now = this.#monotonic();
    if (now < this.#askAgainAt) {
      return;
    }
    try {
      await this.recheck();
      this.#patience.answered();
    } catch (error) {
      const pause = this.#patience.pause();
      this.#options.logger.error({ error, again_in_s: pause ?? null }, "gateway_recheck_failed");
      if (pause === undefined) {
        for (const login of [...this.#open.keys()]) {
          this.#end(login, "unchecked");
        }
      }
      this.#askAgainAt = now + (pause ?? 0);
    }
  }

  /** End what was opened with keys that would not open it now, or with this one of them. */
  async recheck(fingerprint?: string): Promise<void> {
    const logins = [...this.#open.keys()].filter(
      ({ record }) => fingerprint === undefined || record.fingerprint === fingerprint,
    );
    if (logins.length === 0) {
      return;
    }
    const records = await this.keys.lookUpAll(new Set(logins.map(({ record }) => record.fingerprint)));
    for (const login of logins) {
      const why = this.#whyEnded(login, records.get(login.record.fingerprint));
      if (why !== undefined && this.#open.has(login)) {
        this.#end(login, why);
      }
    }
  }

  #end(login: GatewayLogin, why: keyof typeof ENDED): void {
    const visit = this.#open.get(login) as Visit;
    this.#open.delete(login);
    this.#write("gateway.closed", login.said, login.record, "", { reason: why });
    // A gateway does not connect again after this code.
    visit.finish({ ...CHANGED, reason: ENDED[why] });
  }

  #whyEnded({ said, role, record: was }: GatewayLogin, now: SshKeyRecord | undefined): keyof typeof ENDED | undefined {
    const isTheSame = (["createdAt", "tenantId", "subjectId"] as const).every((field) => now?.[field] === was[field]);
    // One that was removed and registered again is another key.
    const record = isTheSame ? now : undefined;
    const why = this.keys.whyRefused(record);
    return why ?? (this.#role(said.gateway, record as SshKeyRecord) === role ? undefined : "role_changed");
  }
}
