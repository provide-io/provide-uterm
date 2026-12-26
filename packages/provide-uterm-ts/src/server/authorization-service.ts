//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a caller may do here, by their own sign-in and by the tunnel link they
 * hold beside it.
 *
 * Port of `provide.uterm.server.authorization.AuthorizationService`. A link is
 * for the terminal: a share link shows it and a control link drives it. Whatever
 * is about the session itself, or outlives the link, is judged by who signed in,
 * so a method that does not ask about a link does not honour one by accident.
 *
 * Sessions and profiles belong to a tenant, and nobody reaches another's. That
 * is asked ahead of whoever judges the rest.
 */

import { belongsTo, type OfATenant } from "../auth/tenancy.ts";
import type { BrowserRole } from "../hub/index.ts";
import { pyStrip } from "../pycompat/index.ts";
import { ADMIN_ONLY_CONNECTOR_TYPES, HOST_CONNECTOR_TYPES } from "../serverconfig/index.ts";
import type { AuthorizableSession, Capability } from "./authorization.ts";
import {
  type AuthorizableProfile,
  type AuthorizationProvider,
  type Caller,
  LOCAL_AUTHORIZATION,
} from "./authorization-provider.ts";
import { ShareViewerRevocations } from "./viewer-revocation.ts";

const BROWSER_ROLES: readonly BrowserRole[] = ["viewer", "operator", "admin"];

/** Whether a caller holds a tunnel link and did not sign in: they go by the link's name. */
export function isOnlyALink({ link, subject_id }: Caller): boolean {
  return link !== undefined && link.subject_id === subject_id;
}

/** Who a caller is: whoever signed in and, unless it does not count, the holder of their link. */
function identities(caller: Caller, byLink = true): readonly Caller[] {
  const { link, ...own } = caller;
  if (link === undefined) {
    return [caller];
  }
  return [...(byLink ? [link] : []), ...(isOnlyALink(caller) ? [] : [own])];
}

/** Whether one of `callers` may, asked one after the other. */
async function anyOf(callers: readonly Caller[], may: (caller: Caller) => Promise<boolean>): Promise<boolean> {
  for (const caller of callers) {
    if (await may(caller)) {
      return true;
    }
  }
  return false;
}

/** Decides for the server, by the rules of `provider`. */
export class Authorization implements AuthorizationProvider {
  /** The share viewers whose access was taken back. */
  readonly revocations: ShareViewerRevocations;
  readonly #provider: AuthorizationProvider;

  constructor(provider: AuthorizationProvider = LOCAL_AUTHORIZATION, revocations = new ShareViewerRevocations()) {
    this.#provider = provider;
    this.revocations = revocations;
  }

  /**
   * The same decisions, for somebody who has to know a no from no answer.
   *
   * @param silence Told of each question that nobody answered.
   */
  listening(silence: (question: string) => void): Authorization {
    return new Authorization(this.#provider.listening?.(silence) ?? this.#provider, this.revocations);
  }

  /**
   * Who judges a caller by their own sign-in.
   *
   * Nobody signed in when all there is is a link. That is no case for a policy
   * engine: the server's own rules allow nothing to somebody without a role.
   */
  #judgeOf(caller: Caller): AuthorizationProvider {
    return isOnlyALink(caller) ? LOCAL_AUTHORIZATION : this.#provider;
  }

  hasCapability(caller: Caller, capability: Capability): Promise<boolean> {
    return this.#judgeOf(caller).hasCapability(caller, capability);
  }

  isAdmin(caller: Caller): Promise<boolean> {
    return this.#judgeOf(caller).isAdmin(caller);
  }

  /**
   * Whether a caller may have to do with sessions of this kind at all.
   *
   * Some are for admins alone, whoever owns such a session and whatever its
   * visibility, and no link opens one. Asked ahead of the provider, so that none
   * lets anybody else in.
   */
  async canUseConnector(caller: Caller, connectorType: string): Promise<boolean> {
    return (
      !ADMIN_ONLY_CONNECTOR_TYPES.has(pyStrip(connectorType)) || (!isOnlyALink(caller) && (await this.isAdmin(caller)))
    );
  }

  /**
   * Whether a caller may say what a session of this kind runs.
   *
   * Some run programs on the server's own machine, where the files of every
   * tenant are. So neither the admin of a tenant nor that of one session may, and
   * no link; and whoever judges the rest can refuse it, but lets nobody else in.
   */
  async canRunPrograms(caller: Caller, connectorType: string): Promise<boolean> {
    return (
      !HOST_CONNECTOR_TYPES.has(pyStrip(connectorType)) ||
      (!isOnlyALink(caller) &&
        !caller.tenant_id &&
        (await LOCAL_AUTHORIZATION.isAdmin(caller)) &&
        (await this.isAdmin(caller)))
    );
  }

  /**
   * Whether a session or a profile is of a caller's tenant.
   *
   * Without one, an admin is one of the whole server, and a grant that names
   * one session is good for it, whichever tenant that is of.
   */
  belongs(caller: Caller, thing: OfATenant): Promise<boolean> {
    return belongsTo(caller, thing, () => this.isAdmin(caller));
  }

  /** Whether a caller is of a session's tenant, or holds a link to the session. */
  reaches(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return anyOf(identities(caller), (one) => this.belongs(one, session));
  }

  /** Whether a session is there for a caller, who is told otherwise that there is none of that id. */
  async canKnowOf(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return session.visibility === "public" || (await this.reaches(caller, session));
  }

  /** Whether a caller may have to do with something of this kind and tenant, whatever they may do with it. */
  async #mayDealWith(caller: Caller, thing: OfATenant & { connector_type: string }): Promise<boolean> {
    return (await this.canUseConnector(caller, thing.connector_type)) && (await this.belongs(caller, thing));
  }

  async isOwner(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return (await this.#mayDealWith(caller, session)) && this.#judgeOf(caller).isOwner(caller, session);
  }

  canCreateSession(caller: Caller): Promise<boolean> {
    return this.#judgeOf(caller).canCreateSession(caller);
  }

  async canReadProfile(caller: Caller, profile: AuthorizableProfile): Promise<boolean> {
    return (await this.#mayDealWith(caller, profile)) && this.#judgeOf(caller).canReadProfile(caller, profile);
  }

  async canMutateProfile(caller: Caller, profile: AuthorizableProfile): Promise<boolean> {
    return (await this.#mayDealWith(caller, profile)) && this.#judgeOf(caller).canMutateProfile(caller, profile);
  }

  /** Whether a caller may do `action` to a session. A link counts for nothing here. */
  async canMutateSession(caller: Caller, session: AuthorizableSession, action: Capability): Promise<boolean> {
    return (
      (await this.#mayDealWith(caller, session)) && this.#judgeOf(caller).canMutateSession(caller, session, action)
    );
  }

  /**
   * Whether a caller may do `action` at a session's terminal, by a control link
   * or by who they are: hijacking, typing and the input mode.
   */
  async canDriveSession(caller: Caller, session: AuthorizableSession, action: Capability): Promise<boolean> {
    return (
      (await this.canUseConnector(caller, session.connector_type)) &&
      anyOf(
        identities(caller),
        async (one) => (await this.belongs(one, session)) && this.#provider.canMutateSession(one, session, action),
      )
    );
  }

  /**
   * Whether a caller may see a session, by who they are or, unless `byLink` is off, by a link.
   *
   * Whoever is not of its tenant may watch a public one, and has no part in its past.
   */
  canReadSession(caller: Caller, session: AuthorizableSession, { byLink = true } = {}): Promise<boolean> {
    return this.#reads(
      caller,
      byLink,
      session,
      async (one) =>
        (session.visibility === "public" || (await this.belongs(one, session))) &&
        this.#provider.canReadSession(one, session),
    );
  }

  canReadRecording(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return this.#reads(
      caller,
      true,
      session,
      async (one) => (await this.belongs(one, session)) && this.#provider.canReadRecording(one, session),
    );
  }

  /** Asked before the provider, so that none lets a viewer in whose access was taken back. */
  async #reads(
    caller: Caller,
    byLink: boolean,
    session: AuthorizableSession,
    may: (caller: Caller) => Promise<boolean>,
  ): Promise<boolean> {
    return (
      (await this.canUseConnector(caller, session.connector_type)) &&
      anyOf(
        identities(caller, byLink),
        async (one) => !this.revocations.revoked(one, session.session_id) && (await may(one)),
      )
    );
  }

  /** The higher of what a browser is by its caller's sign-in and by their link. */
  async browserRole(caller: Caller, session: AuthorizableSession): Promise<BrowserRole> {
    if (!(await this.canUseConnector(caller, session.connector_type))) {
      return "viewer";
    }
    const roles: BrowserRole[] = [];
    for (const one of identities(caller)) {
      roles.push((await this.belongs(one, session)) ? await this.#provider.browserRole(one, session) : "viewer");
    }
    return BROWSER_ROLES.findLast((role) => roles.includes(role)) as BrowserRole;
  }
}
