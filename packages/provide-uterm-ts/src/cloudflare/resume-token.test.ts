//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A browser comes back with a token only if it was given to whoever has it now. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { type Deployment, stubWorkerd } from "../testing/cf-session.ts";
import { come, deployment, type LinkName } from "../testing/cf-withdrawal.ts";
import type { Visitor } from "./index.ts";
import { isResumeTokenOf, resumeTokenFor } from "./resume-token.ts";

beforeEach(stubWorkerd);
afterEach(() => void vi.unstubAllGlobals());

const principal = { subjectId: "ann", roles: ["admin"], tenantId: "acme", issuer: "https://idp" };
const link = { role: "admin", digest: "a1" } as const;
const isFor = (one: Visitor, other: Visitor): boolean =>
  isResumeTokenOf(resumeTokenFor(JSON.stringify(one)), JSON.stringify(other));

describe("a resume token", () => {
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
