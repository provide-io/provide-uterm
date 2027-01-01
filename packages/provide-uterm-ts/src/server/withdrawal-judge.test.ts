//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who has to go when a right is withdrawn, by the corpus of the reference. */

import { describe, expect, it, vi } from "vitest";
import { ApiKeyStore, anonymousPrincipal, type ServerPrincipal } from "../serverauth/index.ts";
import { must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { settled } from "../testing/socket-harness.ts";
import { type Change, type EngineAnswer, type Opened, WITHDRAWN } from "../testing/withdrawn.ts";
import { type AuthorizationProvider, LOCAL_AUTHORIZATION, WebhookAuthorization } from "./authorization-provider.ts";
import { Authorization } from "./authorization-service.ts";
import { terminalStanding } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";
import { holding, linkHolder } from "./share-link.ts";
import { NoAnswerError, type WebhookEndpoint } from "./webhook-question.ts";
import { type End, Visit, type Visitor, Visits } from "./withdrawal.ts";
import { SessionJudge } from "./withdrawal-judge.ts";

const { opened, judged, engine, ends, people, sessions, changes } = WITHDRAWN;

/** What the policy engine answers. Null is no answer. */
const engineSays: { answers: Record<string, EngineAnswer>; otherwise: EngineAnswer } = { answers: {}, otherwise: null };

vi.mock("./webhook-question.ts", async (original) => {
  const real = await original<typeof import("./webhook-question.ts")>();
  const answerTo = async (_engine: WebhookEndpoint, { action }: { action: string }) => {
    const { [action]: answer = engineSays.otherwise } = engineSays.answers;
    if (answer === null) {
      throw new real.NoAnswerError("away");
    }
    return answer;
  };
  return { ...real, answerTo };
});

const NOW = 1_800_000_000;
const TOKENS = { watch: "a token to watch", drive: "a token to drive" };

/** One session, its links and an API key, as somebody finds them who comes. */
function world(name: string, provider: AuthorizationProvider = LOCAL_AUTHORIZATION, now = () => NOW) {
  const shared = { session_id: "s1", connector_type: "shell", ...must(sessions[name], name) };
  let session = shared as unknown as SessionDefinition | undefined;
  let links: { tokens: Record<string, string>; expiresAt: number } | undefined = {
    tokens: { share: TOKENS.watch, control: TOKENS.drive },
    expiresAt: NOW + 60,
  };
  const apiKeys = new ApiKeyStore({ now: () => NOW });
  const [, key] = apiKeys.createForTenant("acme", "k", { scopes: ["admin"], expiresInS: 60 });
  const authorization = new Authorization(provider);
  const judge = new SessionJudge({
    authorization,
    definition: () => session,
    linkGoodUntil: (_sessionId, holder, token) =>
      links?.tokens[holder] === token ? links.expiresAt : Number.NEGATIVE_INFINITY,
    keyGoodUntil: (keyId) => apiKeys.goodUntil(keyId),
    isAgents: () => false,
    allowAdhocObservers: false,
    now,
  });

  /** One of the people, with the link they have. */
  function visitor(who: string, link: Opened["link"]): Visitor {
    const { subject, role: signedInAs, tenant, iat } = must(people[who], who);
    const own: ServerPrincipal = {
      ...anonymousPrincipal(),
      subject_id: subject === "apikey" ? `apikey:${key.keyId}` : subject,
      tenant_id: tenant,
      roles: new Set([signedInAs]),
      scopes: new Set(["*"]),
      claims: iat === undefined ? {} : { iat },
      // Whoever has a name has signed in.
      ...(!["anonymous", "apikey"].includes(subject) && { signed_in_until: NOW + 60 }),
    };
    const held = link && linkHolder("s1", link === "watch" ? "share" : "control");
    const principal = held === null ? own : holding(own, held);
    return { principal, ...(link && { share: { token: TOKENS[link] } }) };
  }

  return {
    judge,
    visitor,
    /** Somebody at the door, who was let in as the corpus has it. */
    async visit({ door, who, link, role, only_watch }: Opened): Promise<Visit> {
      const visit = new Visit("s1", door, visitor(who, link));
      visit.role = role;
      visit.onlyWatches = only_watch;
      if (door === "terminal") {
        const standing = await terminalStanding(authorization, visit.visitor.principal, session, false);
        expect(standing).toEqual({ role, onlyWatches: only_watch });
      }
      return visit;
    },
    change(
      { session: becomes, links: linksAre, api_key: keyIs, viewers, sign_in: signIn, deleted }: Change,
      there: Visit,
    ): void {
      const { principal } = there.visitor;
      if (signIn !== undefined && principal.signed_in_until !== undefined) {
        principal.signed_in_until = NOW;
      }
      if (linksAre === "revoked") {
        links = undefined;
      } else if (linksAre === "rotated") {
        links = { tokens: { share: "a", control: "b" }, expiresAt: NOW + 60 };
      } else if (linksAre === "expired" && links !== undefined) {
        links.expiresAt = NOW;
      }
      if (keyIs === "revoked") {
        apiKeys.revoke(key.keyId);
      } else if (keyIs === "expired") {
        key.expiresAt = NOW;
      }
      if (viewers !== undefined) {
        authorization.revocations.revoke("s1", NOW);
      }
      session = deleted === true || session === undefined ? undefined : { ...session, ...becomes };
    },
  };
}

/** `end` as the corpus says it. */
function asSaid(end: End | undefined) {
  if (end === undefined) {
    return null;
  }
  const found = Object.entries(ends).find(([, { code, reason }]) => code === end.code && reason === end.reason);
  return { as: must(found, end.reason)[0], status: end.status, detail: end.detail };
}

describe("what is judged after something changed", () => {
  it.each(judged)("$session, $change", async ({ session, change, ended }) => {
    const gone = [];
    for (const { id, session: _session, ...open } of opened.filter((one) => one.session === session)) {
      const { judge, visit, change: happens } = world(session);
      const there = await visit(open);
      expect(judge.letIn(there)).toBe(true);
      expect(await judge.judge(there)).toBeUndefined();
      happens(must(changes[change], change), there);
      const end = asSaid(await judge.judge(there));
      if (end !== null) {
        gone.push({ id, ...end });
      }
    }
    expect(gone).toEqual(ended);
  });
});

it("lets nobody in but those of the corpus", async () => {
  const wrong = [];
  for (const session of Object.keys(sessions)) {
    for (const door of ["terminal", "console", "reader", "lease"] as const) {
      for (const who of Object.keys(people)) {
        for (const link of who === "nobody" ? (["watch", "drive"] as const) : ([null, "watch", "drive"] as const)) {
          const { judge, visitor } = world(session);
          const there = new Visit("s1", door, visitor(who, link));
          there.role = "viewer";
          const isIn = (await judge.judge(there)) === undefined;
          const is = (one: Opened & { session: string }) =>
            one.session === session && one.door === door && one.who === who && one.link === link;
          if (isIn !== opened.some(is)) {
            wrong.push({ session, door, who, link, isIn });
          }
        }
      }
    }
  }
  expect(wrong).toEqual([]);
});

describe("what a policy engine judges", () => {
  const YES = { allow: true, role: "operator" };

  it("is what it says now, and no answer is no word", async () => {
    const wrong = [];
    for (const row of engine) {
      Object.assign(engineSays, { answers: {}, otherwise: YES });
      const provider = new WebhookAuthorization({} as WebhookEndpoint, recording().logger);
      const { judge, visit, change } = world("of the operators", provider);
      const there = await visit(row.open);
      change(must(changes[row.change], row.change), there);
      Object.assign(engineSays, row);
      const end = await judge.judge(there).then(asSaid, (error: unknown) => {
        expect(error).toBeInstanceOf(NoAnswerError);
        return "no answer";
      });
      if (JSON.stringify(end) !== JSON.stringify(row.end)) {
        wrong.push({ ...row, end, wanted: row.end });
      }
    }
    expect(wrong).toEqual([]);
  });

  it("is judged thirty-two at a time, and the next as soon as one is done", async () => {
    const waiting: (() => void)[] = [];
    const slow = {
      ...LOCAL_AUTHORIZATION,
      canReadSession: () => new Promise<boolean>((resolve) => waiting.push(() => resolve(true))),
    };
    const { judge, visit } = world("of the operators", slow);
    const reader = await visit({ door: "reader", who: "bob", link: null });
    const judging = Array.from({ length: 34 }, () => judge.judge(reader));
    await settled();
    expect(waiting).toHaveLength(32);
    waiting[0]?.();
    await judging[0];
    await settled();
    expect(waiting).toHaveLength(33);
    for (let next = 1; next < 34; next += 1) {
      waiting[next]?.();
      await settled();
    }
    expect(await Promise.all(judging)).toEqual(Array(34).fill(undefined));
    // Everybody has left, and there is room for as many again.
    waiting.length = 0;
    const again = Array.from({ length: 33 }, () => judge.judge(reader));
    await settled();
    expect(waiting).toHaveLength(32);
    waiting[0]?.();
    await settled();
    waiting.map((done) => done());
    await Promise.all(again);
  });
});

describe("a worker without a session", () => {
  /** Somebody at the terminal of one, and what becomes of them when `provider` judges. */
  function at(provider: AuthorizationProvider, allowAdhocObservers: boolean) {
    const authorization = new Authorization(provider);
    const judge = new SessionJudge({
      authorization,
      definition: () => undefined,
      linkGoodUntil: () => Number.NEGATIVE_INFINITY,
      keyGoodUntil: () => Number.POSITIVE_INFINITY,
      isAgents: () => false,
      allowAdhocObservers,
      now: () => NOW,
    });
    const there = new Visit("s1", "terminal", world("public").visitor("bob", null));
    return { judge, there: Object.assign(there, { role: "viewer", isAdhoc: true }) };
  }

  it("is watched for as long as anybody may", async () => {
    const may = at(LOCAL_AUTHORIZATION, true);
    expect(await may.judge.judge(may.there)).toBeUndefined();
    const mayNot = at(LOCAL_AUTHORIZATION, false);
    expect(asSaid(await mayNot.judge.judge(mayNot.there))).toEqual({
      as: "changed",
      status: 403,
      detail: "insufficient privileges",
    });
  });
});

it("a question that nobody answers does not matter to somebody who may without it", async () => {
  const silent: AuthorizationProvider = {
    ...LOCAL_AUTHORIZATION,
    listening: (silence) => {
      silence("session.read: away");
      return LOCAL_AUTHORIZATION;
    },
  };
  const { judge, visit } = world("of the operators", silent);
  expect(await judge.judge(await visit({ door: "reader", who: "bob", link: null }))).toBeUndefined();
});

describe("how long something is good", () => {
  async function expectNextWait(judge: SessionJudge, there: Visit, seconds: number) {
    const visits = new Visits(judge, recording().logger);
    const rest = vi.spyOn(there, "rest");
    visits.open(there);
    there.change();
    try {
      await visits.settle(there);
      expect(rest).toHaveBeenCalledWith(seconds);
    } finally {
      visits.close(there);
    }
  }

  it.each(WITHDRAWN.expiry_during_check)(
    "waits $wait_s seconds after a check spanning $started_s to $finished_s with expiry at $expires_s",
    async ({ started_s, finished_s, expires_s, wait_s }) => {
      let wall = started_s;
      const { judge, visit } = world("of the operators", LOCAL_AUTHORIZATION, () => wall);
      const there = await visit({ door: "reader", who: "bob", link: null });
      there.visitor.principal.signed_in_until = expires_s;
      vi.spyOn(judge, "judge").mockImplementationOnce(async () => {
        wall = finished_s;
        return undefined;
      });
      await expectNextWait(judge, there, wait_s);
    },
  );

  it.each([false, true])("handles expiry while waiting for a decision (failed: %s)", async (failed) => {
    let wall = NOW;
    const { judge, visit } = world("of the operators", LOCAL_AUTHORIZATION, () => wall);
    const there = await visit({ door: "reader", who: "bob", link: null });
    const decide = judge.judge.bind(judge);
    vi.spyOn(judge, "judge").mockImplementationOnce(async (current) => {
      const answer = await decide(current);
      wall += 60;
      if (failed) throw new NoAnswerError("away");
      return answer;
    });
    await expectNextWait(judge, there, failed ? 1 : 0);
  });

  it("is until the first thing ends that it rests on, and what has ended is not waited for", async () => {
    const { judge, visit, change } = world("of the operators");
    const driving = { door: "lease", who: "an API key", link: "drive" } as const;
    const bob = await visit({ door: "lease", who: "bob", link: null });
    expect([judge.goodForS(bob), judge.lost(bob)]).toEqual([60, false]);
    change({ sign_in: "expired" }, bob);
    expect([judge.goodForS(bob), judge.lost(bob)]).toEqual([Number.POSITIVE_INFINITY, true]);
    const there = await visit(driving);
    expect([judge.goodForS(there), judge.lost(there)]).toEqual([60, false]);
    change({ links: "expired" }, there);
    expect([judge.goodForS(there), judge.lost(there)]).toEqual([60, true]);
    change({ api_key: "expired" }, there); // pragma: allowlist secret
    expect(judge.goodForS(there)).toBe(Number.POSITIVE_INFINITY);
  });

  it("is for ever by a key that is not one of this server's", async () => {
    const { judge, visitor } = world("of the operators");
    const { signed_in_until: _never, ...bob } = visitor("bob", null).principal;
    const principal = { ...bob, subject_id: "apikey:of-somebody-else" };
    const there = new Visit("s1", "reader", { principal });
    expect([judge.goodForS(there), judge.lost(there)]).toEqual([Number.POSITIVE_INFINITY, false]);
  });

  it("is over by a link whose token nobody has", async () => {
    const { judge, visitor } = world("of the operators");
    const { principal } = visitor("nobody", "watch");
    expect(judge.lost(new Visit("s1", "reader", { principal }))).toBe(true);
  });
});

describe("a terminal", () => {
  it("is let in once it is known as what", async () => {
    const { judge, visitor } = world("of the operators");
    const there = new Visit("s1", "terminal", visitor("bob", null));
    expect(judge.letIn(there)).toBe(false);
    there.role = "viewer";
    expect(judge.letIn(there)).toBe(true);
  });
});
