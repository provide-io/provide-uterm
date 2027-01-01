//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What is left of the right to something that is open.
 *
 * Port of the Python module `provide.uterm.server.withdrawal_judge`. A link and
 * an API key are looked at here, whoever else judges: what is good no more takes
 * no question to a policy engine. What is left after that is judged like
 * somebody who comes now, and held against what was opened. The end of a sign-in
 * ends whatever it opened, for there may be a new one, and only whoever comes
 * back can say so.
 */

import type { BrowserRole } from "../hub/index.ts";
import { anonymousPrincipal, type ServerPrincipal } from "../serverauth/index.ts";
import { type Authorization, isOnlyALink } from "./authorization-service.ts";
import { UNAUTHENTICATED } from "./feature.ts";
import { API_KEY_SUBJECT } from "./identity.ts";
import { mayAttachConsole, terminalStanding } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";
import { holding } from "./share-link.ts";
import type { TokenHolder } from "./tunnels.ts";
import { NoAnswerError } from "./webhook-question.ts";
import {
  CHANGED,
  type End,
  type Judge,
  LINK_ENDED,
  SIGNED_OUT,
  TUNNEL_ENDED,
  UNANSWERED,
  type Visit,
} from "./withdrawal.ts";

/** How many are judged at once: a policy engine is asked about each. */
const AT_ONCE = 32;

const ROLES: readonly BrowserRole[] = ["viewer", "operator", "admin"];

/** Where a judge looks things up. */
export interface JudgeSources {
  authorization: Authorization;
  definition(sessionId: string): SessionDefinition | undefined;
  /** Until when `token` is that of a link to a session, in wall seconds: long ago when it is none. */
  linkGoodUntil(sessionId: string, holder: TokenHolder, token: string): number;
  /** Until when an API key is good, in wall seconds: for ever when none is known by that id. */
  keyGoodUntil(keyId: string): number;
  /** Whether `token` is still that of the agent of a session's tunnel. That it has run out is for the door alone. */
  isAgents(sessionId: string, token: string): boolean;
  /** Whether anybody may watch a worker without a session behind it. */
  allowAdhocObservers: boolean;
  /** Wall seconds. */
  now(): number;
}

/** How much somebody may of what they have open. */
type May = "all" | "less" | "nothing";

/** What became of what somebody came with. */
interface Left {
  /** Nobody, when nothing is left. */
  principal: ServerPrincipal | undefined;
  linkGone: boolean;
  keyGone: boolean;
}

/** Until when the sign-in is good that somebody came with, in wall seconds. */
const signInGoodUntil = ({ visitor }: Visit): number => visitor.principal.signed_in_until ?? Number.POSITIVE_INFINITY;

/** Whether they were told of the people in the session, as nobody is who only watches a public one. */
const wasAmongThem = ({ onlyWatches }: Visit): boolean => onlyWatches === false;

/** The {@link Judge} of a server. */
export class SessionJudge implements Judge {
  readonly #sources: JudgeSources;
  #room = AT_ONCE;
  readonly #waiting: (() => void)[] = [];

  constructor(sources: JudgeSources) {
    this.#sources = sources;
  }

  letIn({ door, role, agentToken }: Visit): boolean {
    return door === "agent" ? agentToken !== undefined : door !== "terminal" || role !== undefined;
  }

  lost(visit: Visit): boolean {
    if (visit.door === "agent") {
      return !this.#sources.isAgents(visit.sessionId, String(visit.agentToken));
    }
    const { linkGone, keyGone } = this.#left(visit);
    return linkGone || keyGone || this.#isSignedOut(visit);
  }

  cutOff({ visitor, sessionId }: Visit): boolean {
    return this.#sources.authorization.revocations.revoked(visitor.principal, sessionId);
  }

  wallNow(): number {
    return this.#sources.now();
  }

  /** The decision already covers expiries at or before its start. Later ones still need a check. */
  goodForS(visit: Visit, startedS?: number): number {
    const now = this.#sources.now();
    const checkedThrough = startedS ?? now;
    const ends = [this.#linkGoodUntil(visit), this.#keyGoodUntil(visit), signInGoodUntil(visit)].filter(
      (end) => end > checkedThrough,
    );
    return Math.max(0, Math.min(...ends) - now);
  }

  #linkGoodUntil({ visitor, sessionId }: Visit): number {
    const { link } = visitor.principal;
    return link === undefined
      ? Number.POSITIVE_INFINITY
      : this.#sources.linkGoodUntil(
          sessionId,
          link.tunnel_share === true ? "share" : "control",
          visitor.share?.token ?? "",
        );
  }

  #keyGoodUntil({ visitor }: Visit): number {
    const { subject_id: subject } = visitor.principal;
    return subject.startsWith(API_KEY_SUBJECT)
      ? this.#sources.keyGoodUntil(subject.slice(API_KEY_SUBJECT.length))
      : Number.POSITIVE_INFINITY;
  }

  #isSignedOut(visit: Visit): boolean {
    return signInGoodUntil(visit) <= this.#sources.now();
  }

  #left(visit: Visit): Left {
    const now = this.#sources.now();
    const { link, ...own } = visit.visitor.principal;
    const [linkGone, keyGone] = [this.#linkGoodUntil(visit) <= now, this.#keyGoodUntil(visit) <= now];
    const still = linkGone || link === undefined ? {} : { link };
    let principal: ServerPrincipal | undefined;
    if (keyGone) {
      principal = still.link && holding(anonymousPrincipal(), still.link);
    } else if (!linkGone || !isOnlyALink(visit.visitor.principal)) {
      principal = { ...own, ...still };
    }
    return { principal, linkGone, keyGone };
  }

  async judge(visit: Visit): Promise<End | undefined> {
    if (visit.door === "agent") {
      return this.lost(visit) ? TUNNEL_ENDED : undefined;
    }
    if (this.cutOff(visit)) {
      return LINK_ENDED;
    }
    if (this.#isSignedOut(visit)) {
      return SIGNED_OUT;
    }
    const left = this.#left(visit);
    const ended = left.linkGone ? LINK_ENDED : CHANGED;
    if (left.principal === undefined) {
      return { ...ended, status: 401, detail: UNAUTHENTICATED };
    }
    await this.#enter();
    try {
      return await this.#ask(visit, left.principal, ended, left.linkGone || left.keyGone);
    } finally {
      this.#leave();
    }
  }

  async #enter(): Promise<void> {
    if (this.#room > 0) {
      this.#room -= 1;
      return;
    }
    await new Promise<void>((resolve) => this.#waiting.push(resolve));
  }

  #leave(): void {
    const next = this.#waiting.shift();
    if (next === undefined) {
      this.#room += 1;
    } else {
      next();
    }
  }

  /**
   * @param ended How it ends for whoever may do nothing any more.
   * @param isLess Whether something that opened it is gone.
   */
  async #ask(visit: Visit, principal: ServerPrincipal, ended: End, isLess: boolean): Promise<End | undefined> {
    const session = this.#sources.definition(visit.sessionId);
    if (session === undefined && !visit.isAdhoc) {
      // The session was deleted. Nothing more comes of it, and one that is
      // made with its id ends what is still open.
      return isLess ? ended : undefined;
    }
    const silent: string[] = [];
    const may = await this.#may(visit, principal, session, silent);
    const [question] = silent;
    if (may !== "all" && question !== undefined) {
      if (isLess) {
        // Something is gone for certain, and nobody says that the rest is
        // enough. Whoever has a right of their own comes back once there is an answer.
        return UNANSWERED;
      }
      throw new NoAnswerError(question);
    }
    if (may === "all") {
      return undefined;
    }
    if (may === "less") {
      // Whoever comes back gets that, also when it was a link that gave more.
      return CHANGED;
    }
    if (session === undefined || (await this.#sources.authorization.canKnowOf(principal, session))) {
      return ended;
    }
    // What a request is answered now is what the next one will be.
    return { ...ended, status: 404, detail: `unknown session: ${session.session_id}` };
  }

  /**
   * How much of what `visit` has `principal` may have.
   *
   * @param silent Is told of the questions that nobody answered.
   */
  async #may(
    visit: Visit,
    principal: ServerPrincipal,
    session: SessionDefinition | undefined,
    silent: string[],
  ): Promise<May> {
    const { authorization, allowAdhocObservers } = this.#sources;
    const judge = authorization.listening((question) => silent.push(question));
    if (visit.door === "terminal") {
      const now = await terminalStanding(judge, principal, session, allowAdhocObservers);
      if (now === undefined) {
        return "nothing";
      }
      const isLower = ROLES.indexOf(now.role) < ROLES.indexOf(visit.role as BrowserRole);
      return isLower || (now.onlyWatches && wasAmongThem(visit)) ? "less" : "all";
    }
    // Only a terminal is opened of a worker that has no session.
    const defined = session as SessionDefinition;
    if (visit.door === "reader") {
      if (!(await judge.canReadSession(principal, defined))) {
        return "nothing";
      }
      return !wasAmongThem(visit) || (await judge.reaches(principal, defined)) ? "all" : "less";
    }
    const drives =
      visit.door === "console"
        ? mayAttachConsole(judge, principal, defined)
        : judge.canDriveSession(principal, defined, "session.control.hijack");
    return (await drives) ? "all" : "nothing";
  }
}
