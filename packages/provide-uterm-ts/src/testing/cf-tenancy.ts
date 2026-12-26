//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The people, the sessions and the answers of the corpus `tenantaccess`, for the tests of the Worker. */

import { tokenFor } from "./cf-callers.ts";
import { loadGolden, must } from "./golden.ts";

/** What somebody is answered: a status, or that they are refused, or that there is no such thing. */
export type Verdict = number | "refused" | "not there";
export type ByPerson<T> = Record<string, T>;

export interface GoldenSession {
  session_id: string;
  owner: string | null;
  tenant_id: string | null;
  visibility: string;
}

export interface Door {
  method: string;
  path: string;
  body: unknown;
  answers: Record<string, ByPerson<Verdict>>;
}

/** What the corpus has of what the Worker has too. */
export const TENANTS = loadGolden<{
  people: ByPerson<{ subject: string; role: string; tenant: string | null }>;
  sessions: GoldenSession[];
  doors: Door[];
  lists: ByPerson<{
    listed: string[];
    owners: Record<string, string | null>;
    bulk_delete: number;
    deleted: string[];
  }>;
  makes: Array<{
    method: string;
    path: string;
    body: object;
    refused: { status: number; body: { detail: string } };
    tenant_id: ByPerson<string | null> | null;
  }>;
  profiles: Array<{
    visibility: string;
    listed: ByPerson<boolean>;
    answers: Record<string, ByPerson<Verdict>>;
  }>;
  logins: Array<{ by: string; event: string; status: number; there: boolean }>;
  leases: Array<{ held_by: string; released_by: string; link: boolean; status: number }>;
  sockets: Array<{
    path: string;
    answers: Record<string, ByPerson<{ role?: string; presence?: boolean }>>;
  }>;
  events: {
    session_id: string;
    insiders: string[];
    written: Array<{ type: string; data: object; watching: object | null }>;
  };
  frames: Record<string, boolean>;
}>("tenantaccess_golden.json");

const tokens = new Map<string, Promise<string>>();

/** The token that somebody signs in with. */
export async function tokenOf(person: string): Promise<string> {
  const { subject, role, tenant } = must(TENANTS.people[person], person);
  const token = tokens.get(person) ?? tokenFor(subject, [role], tenant === null ? {} : { tenant_id: tenant });
  tokens.set(person, token);
  return await token;
}

/** A session as the registry has it. */
export const entryOf = (id: string): GoldenSession =>
  must(
    TENANTS.sessions.find(({ session_id }) => session_id === id),
    id,
  );

/** Everybody whom the corpus asks for at every door. */
export const PEOPLE = Object.keys(TENANTS.lists);
