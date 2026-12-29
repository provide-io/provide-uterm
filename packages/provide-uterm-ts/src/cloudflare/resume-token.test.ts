//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A browser comes back with a token only if it was given to whoever has it now. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { changeLinks, come, deployment, type LinkName } from "../testing/cf-withdrawal.ts";
import { loadGolden } from "../testing/golden.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import type { Visitor } from "./index.ts";
import { isResumeTokenOf, resumeTokenFor } from "./resume-token.ts";

beforeEach(stubWorkerd);
afterEach(() => void vi.unstubAllGlobals());

interface Holder {
  issuer?: string;
  tenant?: string;
  subject?: string;
  link?: string;
}
interface Step {
  browser?: string;
  do: "connect" | "leave" | "hijack" | "release" | "resume" | "rotate" | "restart" | "recreate";
  person?: string | null;
  tenant?: string;
  role?: string;
  link?: "share" | "control";
  session?: string;
  token?: unknown;
  token_of?: string;
  worker?: string[];
  answer?: Record<string, unknown> | null;
}
interface Scenario {
  name: string;
  input_mode: string;
  steps: Step[];
}
const golden = loadGolden<{
  holders: Array<{ had: Holder; shows: Holder; same: boolean }>;
  scenarios: Scenario[];
  restarts: Scenario[];
}>("resumerights_golden.json");
const { tokens: OF_BOTH_WORKERS } = loadGolden<{
  tokens: { name: string; token: string; visitor: Visitor }[];
}>("cfresumetoken_golden.json");

const principal = { subjectId: "ann", roles: ["admin"], tenantId: "acme", issuer: "https://idp" };
const link = { role: "admin", digest: "a1" } as const;
const isFor = (one: Visitor, other: Visitor): boolean =>
  isResumeTokenOf(resumeTokenFor(JSON.stringify(one)), JSON.stringify(other));

describe("a resume token", () => {
  it.each(OF_BOTH_WORKERS)("is taken as the other Worker writes it, for $name", ({ token }) => {
    // They have their random part in common, so whoever has the same mark is the same.
    for (const other of OF_BOTH_WORKERS) {
      expect([other.name, isResumeTokenOf(token, JSON.stringify(other.visitor))]).toEqual([
        other.name,
        other.token === token,
      ]);
    }
  });

  it.each<[string, Visitor, Visitor, boolean]>([
    ["the same person, whatever else is new", { principal }, { principal: { ...principal, roles: [] }, link }, true],
    ["another person", { principal }, { principal: { ...principal, subjectId: "bob" } }, false],
    ["one of another tenant", { principal }, { principal: { ...principal, tenantId: "globex" } }, false],
    ["one of no tenant", { principal }, { principal: { ...principal, tenantId: undefined } }, false],
    ["one of another issuer", { principal }, { principal: { ...principal, issuer: "https://other" } }, false],
    ["whoever has the same link", { link }, { link: { ...link, expiresAt: 5 } }, true],
    ["whoever has another link", { link }, { link: { ...link, digest: "a2" } }, false],
    ["a person with the link of a guest", { link }, { principal, link }, false],
    ["a guest with the link of a person", { principal, link }, { link }, false],
    ["somebody with neither", { link }, {}, false],
  ])("is good or not for %s", (_who, given, now, isGood) => {
    expect(isFor(given, now)).toBe(isGood);
  });

  it.each(golden.holders)("is for whom it was given to: $had, shown by $shows", ({ had, shows, same }) => {
    const visitorOf = ({ issuer, tenant, subject, link: token }: Holder): Visitor => ({
      ...(subject && { principal: { subjectId: subject, roles: [], issuer, tenantId: tenant } }),
      ...(token && { link: { role: "admin", digest: hashToken(token) } }),
    });
    expect(isFor(visitorOf(had), visitorOf(shows))).toBe(same);
  });

  it("is another each time, and says nobody's name", () => {
    const [one, other] = [resumeTokenFor(undefined), resumeTokenFor(undefined)];
    expect(one).not.toBe(other);
    expect(one).toMatch(/^[\w-]{43}\.[\w-]{43}$/);
    expect(isResumeTokenOf(one, undefined)).toBe(true);
    expect(isResumeTokenOf(`${one.split(".")[0]}.${other.split(".")[1]}`, undefined)).toBe(false);
    expect(isResumeTokenOf("before", undefined)).toBe(false);
  });
});

describe("coming back", () => {
  /** One object is one session here, and one that was deleted does not come again. */
  const isHere = ({ steps }: Scenario): boolean =>
    steps.every(({ do: what, session = "s1" }) => what !== "recreate" && session === "s1");

  it.each([...golden.scenarios, ...golden.restarts].filter(isHere))("is as in the reference: $name", async (row) => {
    const app = new Deployment();
    const links = (round: number) => ({
      share_token_hash: hashToken(`share-${round}`),
      control_token_hash: hashToken(`control-${round}`),
    });
    let round = 0;
    app.register({ visibility: "public", ...links(round) });
    let worker = await app.worker();
    await app.say(worker, { type: "worker_hello", input_mode: row.input_mode });
    worker.take();
    const browsers: Record<string, FakeSocket> = {};
    const tokens: Record<string, unknown> = {};
    const said = (name: string): Record<string, unknown>[] => {
      const frames = (browsers[name] as FakeSocket).take();
      tokens[name] = frames.findLast(({ type }) => type === "hello")?.resume_token ?? tokens[name];
      return frames;
    };
    for (const {
      browser = "",
      do: what,
      person,
      tenant,
      role = "",
      link,
      token,
      token_of: whose,
      ...step
    } of row.steps) {
      const socket = browsers[browser] as FakeSocket;
      switch (what) {
        case "connect": {
          const cookie = `uterm_tunnel_s1=${link}-${round}`;
          browsers[browser] = await app.connect("/ws/browser/s1/term", {
            ...(person && { token: await tokenFor(person, [role], tenant === undefined ? {} : { tenant_id: tenant }) }),
            ...(link && { headers: { Cookie: cookie } }),
          });
          said(browser);
          break;
        }
        case "leave":
          await app.hangUp(socket);
          break;
        case "rotate":
          round += 1;
          await changeLinks(app);
          app.register({ visibility: "public", ...links(round), credentials_at: Date.now() / 1000 });
          break;
        case "restart": {
          const [kept] = app.evict();
          worker = kept as FakeSocket;
          break;
        }
        case "resume": {
          await app.say(socket, { type: "resume", token: whose === undefined ? token : tokens[whose] });
          const frames = said(browser);
          const hello = frames.find(({ type, resumed }) => type === "hello" && resumed === true);
          const { hijacked, owner } = frames.findLast(({ type }) => type === "hijack_state") ?? {};
          const answer = hello && {
            ...{ role: hello.role, can_hijack: hello.can_hijack },
            ...{ hijacked, hijacked_by_me: owner === "me" },
          };
          expect(answer ?? null).toEqual(step.answer);
          break;
        }
        default:
          await app.say(socket, { type: `hijack_${what === "hijack" ? "request" : what}` });
          said(browser);
      }
      const orders = worker.take().flatMap(({ type, action }) => (type === "control" ? [action] : []));
      expect([what, orders]).toEqual([what, step.worker ?? []]);
    }
  });

  /** Lose a terminal that has the hijack, and hand over its token. */
  async function lost(app: Deployment, who: string, by: LinkName): Promise<string> {
    const socket = await come(app, who, by);
    const token = String(socket.take()[0]?.resume_token);
    await app.say(socket, { type: "hijack_request" });
    await app.hangUp(socket);
    return token;
  }
  const isBack = (socket: FakeSocket) =>
    socket.take().some(({ type, resumed }) => type === "hello" && resumed === true);

  it.each<[string, LinkName, string, LinkName]>([
    ["an admin of the tenant", null, "the system's admin", null],
    ["an admin of the tenant", null, "nobody", "drive"],
    ["nobody", "drive", "an admin of the tenant", null],
  ])("is not for a stranger, who uses the token up: %s, %s, then %s", async (who, by, stranger, itsLink) => {
    const app = deployment();
    const worker = await app.worker();
    const token = await lost(app, who, by);
    worker.take();
    const other = await come(app, stranger, itsLink);
    other.take();
    await app.say(other, { type: "resume", token });
    expect([other.take(), worker.take()]).toEqual([[], []]);
    const again = await come(app, who, by);
    again.take();
    await app.say(again, { type: "resume", token });
    expect([again.take(), worker.take()]).toEqual([[], []]);
  });

  it("is for a guest with the same link, more than once", async () => {
    const app = deployment();
    await app.worker();
    let token = await lost(app, "nobody", "drive");
    for (let round = 0; round < 2; round += 1) {
      const again = await come(app, "nobody", "drive");
      again.take();
      await app.say(again, { type: "resume", token });
      token = String(app.ctx.db.prepare("SELECT token FROM resume_tokens ORDER BY rowid DESC").get()?.token);
      expect(isBack(again)).toBe(true);
      await app.hangUp(again);
    }
  });
});
