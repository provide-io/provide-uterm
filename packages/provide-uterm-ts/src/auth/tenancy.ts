//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Sessions belong to a tenant: who is one of them, and what is theirs.
 *
 * Port of what `provide.uterm.server.bridge.identity` and
 * `AuthorizationService.belongs` have of it. The server and the Worker both go
 * by this, so nothing here needs Node.
 */

import { pyStrip } from "../pycompat/str.ts";

/** What a tenant's id looks like in every implementation. */
export const TENANT_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/;

/**
 * The trimmed tenant id when it is one, or nothing.
 *
 * Empty or whitespace-only is absent rather than invalid, which only the caller
 * can tell apart; anything else has to match the shared pattern.
 */
export function canonicalTenantId(tenantId: string): string | undefined {
  const text = pyStrip(tenantId);
  return TENANT_PATTERN.test(text) ? text : undefined;
}

/** As much of somebody as says whose they are. */
export interface TenantMember {
  subject_id: string;
  /** Absent, null and empty are all no tenant. */
  tenant_id?: string | null | undefined;
  /** The one session that an admin grant is good for, if it is confined to one. */
  admin_session_scope?: string | null | undefined;
}

/** As much of a session or a profile as says whose it is. */
export interface OfATenant {
  tenant_id?: string | null | undefined;
  /** Absent from a profile. */
  session_id?: string | undefined;
}

/**
 * The person of that name in that tenant, among the people of every tenant.
 *
 * A name means somebody within a tenant alone. No tenant has a slash in it, so
 * the first one ends the tenant, which is empty for whoever has none.
 */
export function identityIn(tenantId: string | null | undefined, subjectId: string): string {
  return `${tenantId ?? ""}/${subjectId}`;
}

/** Who somebody is among the people of every tenant. */
export function identityOf({ tenant_id, subject_id }: TenantMember): string {
  return identityIn(tenant_id, subject_id);
}

/** Whether something and somebody are of one tenant, or both of none. */
export function isOfOneTenant(member: TenantMember, thing: OfATenant): boolean {
  return (member.tenant_id || null) === (thing.tenant_id || null);
}

/** Whether `owner`, in the tenant of `thing`, is this person. Nobody owns what has no owner. */
export function isOwnerIn(member: TenantMember, thing: OfATenant & { owner: string | null }): boolean {
  return thing.owner === member.subject_id && isOfOneTenant(member, thing);
}

/** Whether somebody is a grant for that one session: a share or control link, or an admin of it alone. */
export function namesSession({ subject_id, admin_session_scope }: TenantMember, sessionId: string): boolean {
  return admin_session_scope === sessionId || subject_id.startsWith(`share:${sessionId}:`);
}

/**
 * Whether something is within reach of somebody, who reaches nothing of another
 * tenant.
 *
 * Asked ahead of every other rule, so that none can let anybody else in. An
 * admin without a tenant administers everything, which `isAdmin` is asked for;
 * and a grant that names one session is good for it in any tenant.
 */
export async function belongsTo(
  member: TenantMember,
  thing: OfATenant,
  isAdmin: () => boolean | Promise<boolean>,
): Promise<boolean> {
  if (isOfOneTenant(member, thing)) {
    return true;
  }
  if (member.tenant_id) {
    return false;
  }
  return (thing.session_id !== undefined && namesSession(member, thing.session_id)) || (await isAdmin());
}
