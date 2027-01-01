//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The corpus of what is open when a right is withdrawn. Its generator says how it is played. */

import type { BrowserRole } from "../hub/index.ts";
import type { Door } from "../server/withdrawal.ts";
import { loadGolden } from "./golden.ts";

type EndName = "link" | "changed" | "unanswered" | "signed out" | "tunnel";
type LinkName = "watch" | "drive";

/** One of the people, as a proxy names them. */
export interface Person {
  subject: string;
  role: string;
  tenant: string | null;
  /** When their token was made. */
  iat?: number;
}

/** What somebody has open, and as what they were let in. */
export interface Opened {
  door: Door;
  who: string;
  link: LinkName | null;
  role?: BrowserRole;
  only_watch?: boolean;
}

/** How something ended, or null when it stays. */
interface Verdict {
  as: EndName;
  status: number;
  detail: string;
}

export interface Change {
  session?: Record<string, string>;
  links?: "revoked" | "rotated" | "expired";
  api_key?: "revoked" | "expired";
  viewers?: "revoked";
  sign_in?: "expired";
  deleted?: true;
}

/** What the policy engine answers. Null is no answer. */
export type EngineAnswer = Record<string, unknown> | null;

/** What becomes of a tunnel's agent. */
interface AgentRow {
  came_with: "tunnel" | "every worker";
  change: string;
  tokens: { worker: string; expires_in_s?: number; issued_to?: string } | null;
  let_in: boolean;
  as: EndName | null;
}

/** A sign-in, by who vouches for whom and until when. */
export interface SignIn {
  issuer: string | null;
  tenant: string | null;
  subject: string;
  good_until: number | null;
}

/** What somebody does with a lease, and how long it lasts by then: null once it has ended. */
export interface LeaseStep {
  how: string;
  by: { subject: string; role: string; tenant: string; ends_in_s: number; link: LinkName | null } | null;
  status?: number;
  lasts_s: number | null;
}

/** What a socket, a request, a stream or a lease ended with. */
export interface Ended {
  code?: number;
  reason?: string;
  status?: number;
  detail?: string;
  event?: Record<string, unknown>;
}

interface Step {
  what: string;
  person: Person | string;
  link?: LinkName | null;
  path: string;
  keep?: string;
  role?: string;
  method?: string;
  body?: unknown;
  status?: number;
  ended: Record<string, Ended>;
  worker: string[];
}

export const WITHDRAWN = loadGolden<{
  every_s: number;
  expiry_during_check: { started_s: number; finished_s: number; expires_s: number; wait_s: number }[];
  patience: { name: string; steps: ({ at: number; again_in_s: number | null } | { answered: true })[] }[];
  ends: Record<EndName, { code: number; reason: string; event?: Record<string, unknown> }>;
  people: Record<string, Person>;
  sessions: Record<string, { owner: string; tenant_id: string | null; visibility: string }>;
  changes: Record<string, Change>;
  opened: (Opened & { id: number; session: string })[];
  judged: { session: string; change: string; ended: (Verdict & { id: number })[] }[];
  sign_ins: { exp: number; clock_skew_seconds: number; good_until: number | null }[];
  agents: AgentRow[];
  forgotten: { expires_in_s: number | null; agent: "tunnel" | "every worker" | null; forgotten: boolean }[];
  newer_sign_ins: { before: SignIn; newer: SignIn; carries: boolean }[];
  leases: { name: string; steps: LeaseStep[] }[];
  engine: {
    change: string;
    answers: Record<string, EngineAnswer>;
    otherwise: EngineAnswer;
    open: Opened;
    end: Verdict | "no answer" | null;
  }[];
  wire: Record<string, unknown>[];
  scenarios: { name: string; steps: Step[] }[];
}>("withdrawn_golden.json");
