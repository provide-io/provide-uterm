//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who decides what a caller may do: this server by its own rules, or the
 * operator's policy engine at `governance.authz_webhook_url`.
 *
 * Port of `AuthorizationProvider` of `provide.uterm.server.authorization` and
 * its two implementations. Whatever serves a request asks the hub's provider and
 * never the rules themselves, or the engine would not be asked.
 */

import type { BrowserRole } from "../hub/index.ts";
import { filterKnownRoles } from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import {
  type AuthorizablePrincipal,
  type AuthorizableSession,
  browserRoleFor,
  type Capability,
  canCreateSession,
  canMutateSession,
  canReadSession,
  hasCapability,
  isAdmin,
  isOwner,
} from "./authorization.ts";
import { answerTo, type WebhookEndpoint } from "./webhook-question.ts";

/** As much of a caller as a decision reads. */
export interface Caller extends AuthorizablePrincipal {
  claims?: Readonly<Record<string, unknown>> | undefined;
  link?: Caller | undefined;
}

/** As much of a connection profile as a decision reads. */
export interface AuthorizableProfile {
  profile_id: string;
  owner: string;
  /** The tenant of its owner, if that is of one. */
  tenant_id?: string | null | undefined;
  visibility: string;
  connector_type: string;
}

/** Decides. Every method answers, and one that cannot answers no. */
export interface AuthorizationProvider {
  hasCapability(caller: Caller, capability: Capability): Promise<boolean>;
  /** Whether a caller administers the whole server. */
  isAdmin(caller: Caller): Promise<boolean>;
  isOwner(caller: Caller, session: AuthorizableSession): Promise<boolean>;
  canReadSession(caller: Caller, session: AuthorizableSession): Promise<boolean>;
  canReadRecording(caller: Caller, session: AuthorizableSession): Promise<boolean>;
  canCreateSession(caller: Caller): Promise<boolean>;
  canMutateSession(caller: Caller, session: AuthorizableSession, action: Capability): Promise<boolean>;
  canReadProfile(caller: Caller, profile: AuthorizableProfile): Promise<boolean>;
  canMutateProfile(caller: Caller, profile: AuthorizableProfile): Promise<boolean>;
  /** What a browser is in a session that its caller may read. */
  browserRole(caller: Caller, session: AuthorizableSession): Promise<BrowserRole>;
  /** The same one, which tells `silence` of each question that it has no answer to. Left out by one that knows. */
  listening?(silence: (question: string) => void): AuthorizationProvider;
}

const ownsProfile = (caller: Caller, { owner }: AuthorizableProfile): boolean =>
  owner === caller.subject_id || isAdmin(caller);

/** The server's own rules. */
export const LOCAL_AUTHORIZATION: AuthorizationProvider = {
  hasCapability: async (caller, capability) => hasCapability(caller, capability),
  isAdmin: async (caller) => isAdmin(caller),
  isOwner: async (caller, session) => isOwner(caller, session),
  canReadSession: async (caller, session) => canReadSession(caller, session),
  canReadRecording: async (caller, session) =>
    canReadSession(caller, session) && hasCapability(caller, "session.recording.read"),
  canCreateSession: async (caller) => canCreateSession(caller),
  canMutateSession: async (caller, session, action) => canMutateSession(caller, session, action),
  canReadProfile: async (caller, profile) => profile.visibility === "shared" || ownsProfile(caller, profile),
  canMutateProfile: async (caller, profile) => ownsProfile(caller, profile),
  browserRole: async (caller, session) => browserRoleFor(caller, session),
};

/**
 * Asks a policy engine about every decision.
 *
 * Anything but a clear yes is a no: an address that may not be reached, no
 * answer in time, a status other than 200, an answer nobody signed. Nothing is
 * opened on the strength of one. What is open already is another matter, and its
 * guard hears of the second by {@link WebhookAuthorization.listening}.
 */
export class WebhookAuthorization implements AuthorizationProvider {
  readonly #engine: WebhookEndpoint;
  readonly #logger: Logger;
  readonly #silence: (question: string) => void;

  constructor(engine: WebhookEndpoint, logger: Logger, silence: (question: string) => void = () => undefined) {
    this.#engine = engine;
    this.#logger = logger;
    this.#silence = silence;
  }

  listening(silence: (question: string) => void): AuthorizationProvider {
    return new WebhookAuthorization(this.#engine, this.#logger, silence);
  }

  hasCapability(caller: Caller, capability: Capability): Promise<boolean> {
    return this.#allows(caller, capability);
  }

  /** The engine's word and not the token's: it may have taken the role away. */
  isAdmin(caller: Caller): Promise<boolean> {
    return this.#allows(caller, "admin");
  }

  isOwner(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return this.canMutateSession(caller, session, "session.owner");
  }

  canReadSession(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return this.canMutateSession(caller, session, "session.read");
  }

  canReadRecording(caller: Caller, session: AuthorizableSession): Promise<boolean> {
    return this.canMutateSession(caller, session, "session.recording.read");
  }

  canCreateSession(caller: Caller): Promise<boolean> {
    return this.#allows(caller, "session.control.create");
  }

  canMutateSession(caller: Caller, { session_id }: AuthorizableSession, action: Capability): Promise<boolean> {
    return this.#allows(caller, action, { session_id });
  }

  canReadProfile(caller: Caller, { profile_id }: AuthorizableProfile): Promise<boolean> {
    return this.#allows(caller, "profile.read", { profile_id });
  }

  canMutateProfile(caller: Caller, { profile_id }: AuthorizableProfile): Promise<boolean> {
    return this.#allows(caller, "profile.mutate", { profile_id });
  }

  async browserRole(
    { subject_id, tenant_id = null, roles }: Caller,
    { session_id }: AuthorizableSession,
  ): Promise<BrowserRole> {
    const answer = await this.#ask({
      principal: { subject_id, tenant_id, roles: [...roles] },
      session_id,
      action: "resolve_role",
    });
    // One role this server knows, or the least of them.
    const [role] = filterKnownRoles([answer.role]);
    return role as BrowserRole;
  }

  async #allows(caller: Caller, action: string, context: Readonly<Record<string, string>> = {}): Promise<boolean> {
    const { subject_id, tenant_id = null, roles, scopes, claims = {} } = caller;
    const answer = await this.#ask({
      principal: { subject_id, tenant_id, roles: [...roles], scopes: [...scopes], claims },
      action,
      context,
    });
    // Any truthy value would include the text "false".
    return answer.allow === true;
  }

  /** The engine's answer, which says nothing when there is none. */
  async #ask(question: Readonly<Record<string, unknown>>): Promise<Readonly<Record<string, unknown>>> {
    try {
      return await answerTo(this.#engine, question);
    } catch (error) {
      const { message } = error as Error;
      this.#logger.warn({ action: question.action, error: diagnosticCode(error) }, "webhook_authz_failed");
      this.#silence(`${question.action}: ${message}`);
      return {};
    }
  }
}
