//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A session on the Worker that people have something open of, by the corpus `withdrawn`. */

import { expect } from "vitest";
import { INVITE_REDEEM_HEADER, INVITE_REDEEM_PREFIX, INVITE_REDEEM_PROVENANCE } from "../cloudflare/index.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import type { FakeSocket } from "./cf-durable-object.ts";
import { Deployment, ORIGIN, tokenFor } from "./cf-session.ts";
import { loadGolden, must } from "./golden.ts";

/** The link that somebody comes with, if any. */
export type LinkName = "watch" | "drive" | null;
/** Something that somebody has open. */
interface Opened {
  id: number;
  session: string;
  door: string;
  who: string;
  link: LinkName;
  role?: string;
  only_watch?: boolean;
}

/** A sign-in, as much of one as says whether it is somebody's newer one. */
interface SignIn {
  issuer: string | null;
  tenant: string | null;
  subject: string;
  good_until: number | null;
}

/** What is done with a lease, by whom, and how long it lasts then. */
export interface LeaseStep {
  how: string;
  by: { subject: string; role: string; tenant: string; ends_in_s: number; link: LinkName } | null;
  status?: number;
  lasts_s: number | null;
}

/** What is open, what changes, and how it ends. */
export const golden = loadGolden<{
  ends: Record<string, { code: number; reason: string }>;
  people: Record<string, { subject: string; role: string; tenant: string | null }>;
  sessions: Record<string, { owner: string; tenant_id: string | null; visibility: string }>;
  changes: Record<string, { session?: Record<string, string>; links?: string; sign_in?: string }>;
  opened: Opened[];
  judged: Array<{ session: string; change: string; ended: Array<{ id: number; as: string }> }>;
  sign_ins: Array<{ exp: number; clock_skew_seconds: number; good_until: number | null }>;
  agents: Array<{
    came_with: "tunnel" | "every worker";
    change: string;
    tokens: { worker: string; expires_in_s?: number; issued_to?: string } | null;
    let_in: boolean;
    as: string | null;
  }>;
  newer_sign_ins: Array<{ before: SignIn; newer: SignIn; carries: boolean }>;
  leases: Array<{ name: string; steps: LeaseStep[] }>;
}>("withdrawn_golden.json");

/** When everybody comes, in seconds since the epoch. */
export const NOW = 1_800_000_000;
/** How long the links are good. */
export const EXPIRES_IN_S = 45;
/** How long a sign-in is good, with what the clocks may differ. */
export const SIGNED_IN_S = 86_400 + 30;

/** The tokens of the links. */
export const TOKENS = { watch: "the-token-to-watch", drive: "the-token-to-drive" };
/** What the registry has of them. */
export const LINKS = {
  share_token_hash: hashToken(TOKENS.watch),
  control_token_hash: hashToken(TOKENS.drive),
  expires_at: NOW + EXPIRES_IN_S,
};

/** What somebody shows who comes with a link, or signed in, or both. */
export async function shown(
  who: string,
  link: LinkName,
): Promise<{ token?: string; headers?: Record<string, string> }> {
  const { subject, role, tenant } = must(golden.people[who], who);
  return {
    ...(who !== "nobody" && { token: await tokenFor(subject, [role], tenant === null ? {} : { tenant_id: tenant }) }),
    ...(link !== null && { headers: { Cookie: `uterm_tunnel_s1=${TOKENS[link]}` } }),
  };
}

/** A session of alice's, which operators see, with its links. */
export function deployment(more: Record<string, unknown> = {}): Deployment {
  const app = new Deployment();
  app.register({ ...golden.sessions["of the operators"], ...LINKS, ...more });
  return app;
}

/** Somebody comes to the terminal. */
export const come = async (app: Deployment, who: string, link: LinkName = null): Promise<FakeSocket> =>
  await app.connect("/ws/browser/s1/term", await shown(who, link));

/** What became of a socket. */
export const fateOf = (socket: FakeSocket): unknown => (socket.closed.length === 0 ? "stays" : socket.closed);
/** Tell the object, as the Worker does, that the tokens of the links are about to be others or none. */
export async function changeLinks(app: Deployment): Promise<void> {
  const told = new Request(`${ORIGIN}${INVITE_REDEEM_PREFIX}s1/credentials`, {
    method: "POST",
    headers: { [INVITE_REDEEM_HEADER]: INVITE_REDEEM_PROVENANCE },
    body: JSON.stringify({ credentials_at: Date.now() / 1000 }),
  });
  expect((await app.runtime.fetch(told)).status).toBe(200);
  await app.ctx.settle();
}

/** Throw the runtime away, and find the same sockets in the next one. */
export function hibernate(app: Deployment, sockets: Record<string, FakeSocket>): Record<string, FakeSocket> {
  const before = app.ctx.sockets;
  const after = app.evict();
  return Object.fromEntries(
    Object.entries(sockets).map(([name, socket]) => [name, after[before.indexOf(socket)] as FakeSocket]),
  );
}
