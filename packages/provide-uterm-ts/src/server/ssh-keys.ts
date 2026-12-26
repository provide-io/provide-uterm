//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Whom a registered SSH key stands for, and for how long.
 *
 * The rules are those of `docs/ard-ssh-gateway-login.md`: a person's own key
 * follows their role and is good while they keep signing in; one that an admin
 * gave them is good until it expires, and never does more than the admin said.
 * Port of the Python module `provide.uterm.server.ssh_keys`.
 */

import type { ControlPlane, SshKeyRecord, Transaction } from "../controlplane/index.ts";
import { ANONYMOUS_SUBJECT, type ServerPrincipal } from "../serverauth/index.ts";
import type { PublicKey } from "../sshlogin/index.ts";
import { highestRole } from "./authorization.ts";

export const MAX_KEYS_PER_SUBJECT = 20;
export const MAX_KEYS = 100_000;
/** How long a key that an admin gives somebody may be good for. */
export const MIN_KEY_LIFETIME_S = 60;
export const MAX_KEY_LIFETIME_S = 365 * 86_400;

/** What a key may do, the least first. */
const ROLES = ["viewer", "operator", "admin"];

const DAY_S = 86_400;
/** A sign-in is written down at most this often while the role stays the same. */
const SEEN_EVERY_S = 60;
/** For so many people at once is it remembered that it was. */
const SEEN_MAX = 10_000;

/** Why a key opens nothing. */
export type KeyEnd = "unknown_key" | "expired_key" | "idle_key";

/** The key is registered already. Whose it is, is not said. */
export class SshKeyTakenError extends Error {
  constructor() {
    super("this key is registered already");
  }
}

/** There is no room for another key. */
export class TooManySshKeysError extends Error {}

/** The one of two roles that may do less. */
export function lowerRole(one: string, other: string): string {
  return ROLES.indexOf(one) < ROLES.indexOf(other) ? one : other;
}

/** Whether `subject` is a link's or an API key's, and nobody who could sign in. */
export function isNoPerson(subject: string): boolean {
  return subject === ANONYMOUS_SUBJECT || /^(?:share|apikey):/.test(subject);
}

/**
 * Whether a person stands behind `principal`, with all that they may do.
 *
 * Not a link, an API key, an admin of one session alone, nor a token that was
 * narrowed: what any of them was given must not outlive it as a key.
 */
export function isOrdinarySignIn(principal: ServerPrincipal): boolean {
  const { subject_id: subject, scopes, link } = principal;
  return (
    subject !== "" &&
    !isNoPerson(subject) &&
    link?.subject_id !== subject &&
    principal.tunnel_share !== true &&
    principal.admin_session_scope === null &&
    (scopes.size === 0 || scopes.has("*"))
  );
}

/** Whose a key is, and what it may do. */
interface Holder {
  subjectId: string;
  tenantId: string | null;
  role: string;
  createdBy: string;
  expiresAt?: number;
}

/** What an admin says of a key that they give somebody. */
export interface GivenKey {
  subjectId: string;
  role: string;
  expiresInS: number;
}

/** Whether a key is `principal`'s own. */
const isOwn = (key: SshKeyRecord, { tenant_id: tenant, subject_id: subject }: ServerPrincipal) =>
  (key.tenantId ?? null) === tenant && key.subjectId === subject;

/** The keys of one person, as the store is asked for them. */
const ownerOf = ({ tenant_id: tenant, subject_id: subjectId }: ServerPrincipal) => ({
  tenantId: tenant ?? undefined,
  subjectId,
});

/** The registered keys of one server. */
export class SshKeys {
  readonly #plane: ControlPlane;
  readonly #maxIdleS: number;
  readonly #now: () => number;
  /** The change or the look before the next one. */
  #before: Promise<unknown> = Promise.resolve();
  /** Whose sign-in was written down: with which role, and when. The latest is the last. */
  readonly #seen = new Map<string, { role: string; at: number }>();

  /** @param now Wall-clock seconds. */
  constructor(plane: ControlPlane, maxIdleDays: number, now: () => number) {
    this.#plane = plane;
    this.#maxIdleS = maxIdleDays * DAY_S;
    this.#now = now;
  }

  /**
   * Do `work` when nothing else is being done.
   *
   * One at a time, or two that count the same keys would both find room.
   *
   * @param isChange Whether what it wrote is to stay.
   */
  #alone<T>(isChange: boolean, work: (tx: Transaction) => Promise<T>): Promise<T> {
    const run = async () => {
      const tx = await this.#plane.begin();
      try {
        const result = await work(tx);
        if (isChange) {
          await tx.commit();
        }
        return result;
      } finally {
        await tx.rollback();
      }
    };
    const done = this.#before.then(run);
    this.#before = done.catch(() => undefined);
    return done;
  }

  /** Why the key opens nothing now, or nothing if it does. */
  whyRefused(record: SshKeyRecord | undefined): KeyEnd | undefined {
    if (record === undefined) {
      return "unknown_key";
    }
    const now = this.#now();
    if (record.expiresAt !== undefined) {
      return now >= record.expiresAt ? "expired_key" : undefined;
    }
    return now >= record.lastSeenAt + this.#maxIdleS ? "idle_key" : undefined;
  }

  /** Register `key` for whoever signed in as `principal`. */
  addOwn(principal: ServerPrincipal, key: PublicKey, name: string): Promise<SshKeyRecord> {
    const { subject_id: subjectId, tenant_id: tenantId } = principal;
    return this.#add(key, name, { subjectId, tenantId, role: highestRole(principal), createdBy: subjectId });
  }

  /** Register `key` for somebody in the tenant of `admin`. */
  addFor(admin: ServerPrincipal, key: PublicKey, name: string, given: GivenKey): Promise<SshKeyRecord> {
    return this.#add(key, name, {
      subjectId: given.subjectId,
      tenantId: admin.tenant_id,
      role: lowerRole(given.role, highestRole(admin)),
      createdBy: admin.subject_id,
      expiresAt: this.#now() + given.expiresInS,
    });
  }

  async #add(key: PublicKey, name: string, { tenantId, ...holder }: Holder): Promise<SshKeyRecord> {
    const now = this.#now();
    const record: SshKeyRecord = {
      fingerprint: key.fingerprint,
      publicKey: key.text,
      keyType: key.keyType,
      name,
      createdAt: now,
      lastSeenAt: now,
      tenantId: tenantId ?? undefined,
      ...holder,
    };
    await this.#alone(true, async ({ sshKeys }) => {
      if ((await sshKeys.getSshKey(record.fingerprint)) !== undefined) {
        throw new SshKeyTakenError();
      }
      const { subjectId } = holder;
      if ((await sshKeys.listSshKeys({ tenantId: record.tenantId, subjectId })).length >= MAX_KEYS_PER_SUBJECT) {
        throw new TooManySshKeysError(`at most ${MAX_KEYS_PER_SUBJECT} keys for one person`);
      }
      if ((await sshKeys.countSshKeys()) >= MAX_KEYS) {
        throw new TooManySshKeysError("this server has no room for another key");
      }
      await sshKeys.addSshKey(record);
    });
    return record;
  }

  /** The person's own keys or, `asAdmin`, all that they answer for: their tenant's, or everybody's. */
  listFor(principal: ServerPrincipal, asAdmin: boolean): Promise<SshKeyRecord[]> {
    const owner = ownerOf(principal);
    const everybody = owner.tenantId === undefined ? undefined : { tenantId: owner.tenantId };
    return this.#alone(false, ({ sshKeys }) => sshKeys.listSshKeys(asAdmin ? everybody : owner));
  }

  /** Remove a key that is `principal`'s own or, `asAdmin`, one that they answer for; nothing if there is none. */
  remove(fingerprint: string, principal: ServerPrincipal, asAdmin: boolean): Promise<SshKeyRecord | undefined> {
    return this.#alone(true, async ({ sshKeys }) => {
      const record = await sshKeys.getSshKey(fingerprint);
      if (record === undefined) {
        return undefined;
      }
      const { tenant_id: tenant } = principal;
      const answersFor = asAdmin && (tenant === null || tenant === record.tenantId);
      if (!isOwn(record, principal) && !answersFor) {
        return undefined;
      }
      await sshKeys.deleteSshKey(fingerprint);
      return record;
    });
  }

  /** The key, if it opens something now, or why it does not. With `use` it is written down that it was used. */
  lookUp(
    fingerprint: string,
    use: boolean,
  ): Promise<{ record: SshKeyRecord | undefined; refused: KeyEnd | undefined }> {
    return this.#alone(use, async ({ sshKeys }) => {
      const record = await sshKeys.getSshKey(fingerprint);
      const refused = this.whyRefused(record);
      if (use && record !== undefined && refused === undefined) {
        await sshKeys.updateSshKey({ ...record, lastUsedAt: this.#now() });
      }
      return { record, refused };
    });
  }

  /** The keys that are there of those with these fingerprints. */
  lookUpAll(fingerprints: Iterable<string>): Promise<ReadonlyMap<string, SshKeyRecord>> {
    return this.#alone(false, async ({ sshKeys }) => {
      const found = new Map<string, SshKeyRecord>();
      for (const fingerprint of fingerprints) {
        const record = await sshKeys.getSshKey(fingerprint);
        if (record !== undefined) {
          found.set(fingerprint, record);
        }
      }
      return found;
    });
  }

  /**
   * Let the keys of `principal` follow the person.
   *
   * A key that an admin gave somebody is only ever lowered to their role: it
   * says what the admin allowed, and the person's rise does not widen it.
   */
  async signedIn(principal: ServerPrincipal): Promise<void> {
    if (!isOrdinarySignIn(principal)) {
      return;
    }
    const who = JSON.stringify([principal.tenant_id, principal.subject_id]);
    const [role, now] = [highestRole(principal), this.#now()];
    const last = this.#seen.get(who);
    if (last?.role === role && now < last.at + SEEN_EVERY_S) {
      return;
    }
    await this.#alone(true, async ({ sshKeys }) => {
      for (const record of await sshKeys.listSshKeys(ownerOf(principal))) {
        const isPersons = record.expiresAt === undefined;
        await sshKeys.updateSshKey({
          ...record,
          role: isPersons ? role : lowerRole(role, record.role),
          lastSeenAt: now,
        });
      }
    });
    this.#seen.delete(who);
    this.#seen.set(who, { role, at: now });
    if (this.#seen.size > SEEN_MAX) {
      const [longestAgo] = this.#seen.keys();
      this.#seen.delete(longestAgo as string);
    }
  }
}
