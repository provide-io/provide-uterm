//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The corpus of who reaches what, by the tenant they are of. */

import { loadGolden, must } from "./golden.ts";

/** What each of the people gets. */
type Answers = Record<string, string | number>;
type Stranger = { code: number; reason: string };

export interface TenantCorpus {
  people: Record<string, { subject: string; role: string; tenant: string | null }>;
  sessions: { session_id: string; visibility: string; owner: string | null; tenant_id: string | null }[];
  doors: {
    method: string;
    path: string;
    body: Record<string, unknown> | null;
    unknown: { status: number; body: unknown };
    answers: Record<string, Answers>;
  }[];
  sockets: { path: string; answers: Record<string, Record<string, { role: string; presence: boolean } | Stranger>> }[];
  lists: Record<
    string,
    {
      listed: string[];
      owners: Record<string, string | null>;
      tenants: Record<string, string | null>;
      bulk_delete: number;
      deleted: string[];
    }
  >;
  events: {
    session_id: string;
    written: { type: string; data: Record<string, unknown>; watching: Record<string, unknown> | null }[];
    insiders: string[];
  };
  /** Which frames for all browsers of a session reach those who are not of its tenant. */
  frames: Record<string, boolean>;
  makes: {
    method: string;
    path: string;
    body: Record<string, unknown>;
    refused: { status: number; body: unknown };
    tenant_id: Record<string, string | null> | null;
  }[];
  profiles: { visibility: string; listed: Record<string, boolean>; answers: Record<string, Answers> }[];
  approvals: {
    waiting: Record<string, string[]>;
    people: Record<string, { sees: string[] | "refused"; rejects: Answers }>;
  };
  groups: {
    made: { by: string; members: string[]; status: number; error: string | null }[];
    seen: Record<string, { lists: boolean; sends: number; grants: number; deletes: number }>;
  };
  /** The captured sessions that ended, and what everybody gets of them. */
  previous: {
    ended: { session_id: string; owner: string | null; tenant_id: string | null; visibility: string }[];
    people: Record<string, { listed: string[]; answers: Record<string, Answers> }>;
  };
  /** What becomes of the login that alice of acme told of. */
  logins: { by: string; event: "open" | "close"; status: number; there: boolean }[];
  leases: { held_by: string; released_by: string; link: boolean; status: number }[];
  connections: { first: string; second: string; refused: boolean }[];
  adhoc: Record<"true" | "false", Record<string, string | null>>;
}

export const TENANTS = loadGolden<TenantCorpus>("tenantaccess_golden.json");
export const SESSIONS = TENANTS.sessions.map((session) => ({ ...session, connector_type: "shell" }));
/** Who asks at each door. */
export const ASKING = Object.keys(must(TENANTS.doors[0], "a door").answers["acmes-private"] as Answers);

/** What a proxy says of one of the people. */
export function asPerson(name: string): Record<string, string> {
  const { subject, role, tenant } = must(TENANTS.people[name], name);
  const said = { "x-uterm-principal": subject, "x-uterm-role": role };
  return tenant === null ? said : { ...said, "x-uterm-tenant": tenant };
}
