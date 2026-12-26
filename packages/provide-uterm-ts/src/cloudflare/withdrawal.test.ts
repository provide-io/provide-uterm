//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is open ends with the right to it, by the corpus `withdrawn`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, ENV, ORIGIN, request, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import {
  attachmentFields,
  callerOf,
  configFromEnv,
  INVITE_REDEEM_HEADER,
  INVITE_REDEEM_PREFIX,
  INVITE_REDEEM_PROVENANCE,
  KV_REFRESH_S,
  type SessionAuthContext,
  SessionEntry,
  sessionAuthContext,
} from "./index.ts";
import { endOf } from "./withdrawal.ts";

type Link = "watch" | "drive" | null;
interface Opened {
  id: number;
  session: string;
  door: string;
  who: string;
  link: Link;
  role?: string;
  only_watch?: boolean;
}

const golden = loadGolden<{
  ends: Record<string, { code: number; reason: string }>;
  people: Record<string, { subject: string; role: string; tenant: string | null }>;
  sessions: Record<string, { owner: string; tenant_id: string | null; visibility: string }>;
  changes: Record<string, { session?: Record<string, string>; links?: string; api_key?: string; viewers?: string }>;
  opened: Opened[];
  judged: Array<{ session: string; change: string; ended: Array<{ id: number; as: string }> }>;
}>("withdrawn_golden.json");

const NOW = 1_800_000_000;
const EXPIRES_IN_S = 45;

/** Who a Worker does not know, and what does not change there. The end of a session is another test's. */
const ELSEWHERE = { people: ["an API key", "a guest"], changes: ["API key", "viewers", "deleted"] };
const isHere = (name: string, elsewhere: readonly string[]) => !elsewhere.some((word) => name.includes(word));

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date", "performance"], now: NOW * 1000 });
  await stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const TOKENS = { watch: "the-token-to-watch", drive: "the-token-to-drive" };
const LINKS = {
  share_token_hash: hashToken(TOKENS.watch),
  control_token_hash: hashToken(TOKENS.drive),
  expires_at: NOW + EXPIRES_IN_S,
};

/** What somebody shows who comes with a link, or signed in, or both. */
async function shown(who: string, link: Link): Promise<{ token?: string; headers?: Record<string, string> }> {
  const { subject, role, tenant } = must(golden.people[who], who);
  return {
    ...(who !== "nobody" && { token: await tokenFor(subject, [role], tenant === null ? {} : { tenant_id: tenant }) }),
    ...(link !== null && { headers: { Cookie: `uterm_tunnel_s1=${TOKENS[link]}` } }),
  };
}

describe("whoever has something open", () => {
  /** What a decision is made from when a session and its links are as an entry says. */
  async function contextOf(entry: Record<string, unknown>): Promise<SessionAuthContext> {
    const read = new SessionEntry({ get: async () => JSON.stringify(entry) } as never);
    await read.refresh("s1");
    return sessionAuthContext("s1", configFromEnv(ENV), read, entry);
  }

  it.each(golden.judged.filter(({ change }) => isHere(change, ELSEWHERE.changes)))(
    "goes or stays as in the reference: $session, $change",
    async ({ session, change, ended }) => {
      const before = { ...golden.sessions[session], ...LINKS };
      const at = await contextOf(before);
      const { links, session: other } = must(golden.changes[change], change);
      const gone = { share_token_hash: null, control_token_hash: null };
      const rotated = { share_token_hash: hashToken("a"), control_token_hash: hashToken("b") };
      const after = await contextOf({
        ...before,
        ...other,
        ...(links === "revoked" ? gone : links === "rotated" && rotated),
      });
      const doors = golden.opened.filter(
        (row) =>
          row.session === session && ["terminal", "lease"].includes(row.door) && isHere(row.who, ELSEWHERE.people),
      );
      const seen: Record<number, unknown> = {};
      const expected: Record<number, unknown> = {};
      for (const { id, who, link, door, role = "admin", only_watch: outsider = false } of doors) {
        const caller = await callerOf(request("/", await shown(who, link)), () => at);
        expect({ id, role: caller.role, outsider: caller.outsider }).toEqual({ id, role, outsider });
        const end = endOf(caller, caller.visitor, after, links === "expired" ? NOW + EXPIRES_IN_S + 1 : NOW);
        seen[id] = end && { ...end, door };
        const as = ended.find((row) => row.id === id)?.as;
        expected[id] = as && { code: golden.ends[as]?.code, reason: golden.ends[as]?.reason, door };
        if (door === "lease") {
          // A lease has nobody at the other end who is told why.
          [seen[id], expected[id]] = [end !== undefined, as !== undefined];
        }
      }
      expect(doors.length).toBeGreaterThan(5);
      expect(seen).toEqual(expected);
    },
  );
});

/** A session of alice's, which operators see, with its links. */
function deployment(more: Record<string, unknown> = {}): Deployment {
  const app = new Deployment();
  app.register({ ...golden.sessions["of the operators"], ...LINKS, ...more });
  return app;
}

/** Somebody comes to the terminal. */
const come = async (app: Deployment, who: string, link: Link = null): Promise<FakeSocket> =>
  await app.connect("/ws/browser/s1/term", await shown(who, link));

/** What became of a socket. */
const fateOf = (socket: FakeSocket): unknown => (socket.closed.length === 0 ? "stays" : socket.closed);
const [LINK_ENDED, CHANGED] = [[golden.ends.link], [golden.ends.changed]].map((end) =>
  end.map((said) => ({ code: said?.code, reason: said?.reason })),
);

/** Tell the object, as the Worker does, that the tokens of the links are about to be others or none. */
async function changeLinks(app: Deployment): Promise<void> {
  const told = new Request(`${ORIGIN}${INVITE_REDEEM_PREFIX}s1/credentials`, {
    method: "POST",
    headers: { [INVITE_REDEEM_HEADER]: INVITE_REDEEM_PROVENANCE },
    body: JSON.stringify({ credentials_at: Date.now() / 1000 }),
  });
  expect((await app.runtime.fetch(told)).status).toBe(200);
  await app.ctx.settle();
}

/** Whoever has a terminal open: guests, people of the session with a link and without one. */
async function everybody(app: Deployment): Promise<Record<string, FakeSocket>> {
  return {
    "a guest who watches": await come(app, "nobody", "watch"),
    "a guest who drives": await come(app, "alice of another tenant", "drive"),
    "bob, with a link to watch": await come(app, "bob", "watch"),
    "bob, with a link to drive": await come(app, "bob", "drive"),
    alice: await come(app, "alice"),
  };
}
const fates = (sockets: Record<string, FakeSocket>) =>
  Object.fromEntries(Object.entries(sockets).map(([name, socket]) => [name, fateOf(socket)]));

/** Throw the runtime away, and find the same sockets in the next one. */
function hibernate(app: Deployment, sockets: Record<string, FakeSocket>): Record<string, FakeSocket> {
  const before = app.ctx.sockets;
  const after = app.evict();
  return Object.fromEntries(
    Object.entries(sockets).map(([name, socket]) => [name, after[before.indexOf(socket)] as FakeSocket]),
  );
}

describe("a terminal", () => {
  const WITHOUT_LINKS = {
    "a guest who watches": LINK_ENDED,
    "a guest who drives": LINK_ENDED,
    "bob, with a link to watch": "stays",
    "bob, with a link to drive": CHANGED,
    alice: "stays",
  };

  it.each([false, true])("ends with the link it was opened with (after hibernation: %s)", async (sleeps) => {
    const app = deployment();
    let sockets = await everybody(app);
    sockets = sleeps ? hibernate(app, sockets) : sockets;
    await changeLinks(app);
    expect(fates(sockets)).toEqual(WITHOUT_LINKS);
    // Whoever has a right of their own comes back with that.
    const again = await come(app, "bob");
    expect(again.take()[0]).toMatchObject({ type: "hello", role: "operator" });
  });

  it.each([false, true])("ends when the link expires (after hibernation: %s)", async (sleeps) => {
    const app = deployment();
    let sockets = await everybody(app);
    expect(app.ctx.alarmAt).toBe((NOW + EXPIRES_IN_S) * 1000 + 1);
    sockets = sleeps ? hibernate(app, sockets) : sockets;
    // No answer from the registry says nothing of the link, whose end is known.
    app.kv.broken = sleeps;
    vi.advanceTimersByTime((EXPIRES_IN_S - 1) * 1000);
    await app.ring();
    expect(new Set(Object.values(fates(sockets)))).toEqual(new Set(["stays"]));
    expect(app.ctx.alarmAt).toBe((NOW + EXPIRES_IN_S) * 1000 + 1);
    // At that moment it is still good, as at the door.
    vi.advanceTimersByTime(1000);
    await app.ring();
    expect(new Set(Object.values(fates(sockets)))).toEqual(new Set(["stays"]));
    expect(app.ctx.alarmAt).toBe((NOW + EXPIRES_IN_S) * 1000 + 1);
    vi.advanceTimersByTime(1);
    await app.ring();
    expect(fates(sockets)).toEqual(WITHOUT_LINKS);
    // With nobody left who has a link, it is only woken to write to a registry that did not take it.
    expect(app.ctx.alarmAt).toBe(sleeps ? (NOW + EXPIRES_IN_S + KV_REFRESH_S) * 1000 + 1 : undefined);
  });

  it("ends within two minutes if the object was not told that the links are others", async () => {
    const app = deployment({ expires_at: undefined });
    await app.worker();
    const sockets = await everybody(app);
    app.register({
      ...golden.sessions["of the operators"],
      ...LINKS,
      share_token_hash: null,
      control_token_hash: null,
    });
    for (let round = 0; round < 2; round += 1) {
      vi.advanceTimersByTime(KV_REFRESH_S * 1000);
      await app.ring();
    }
    expect(fates(sockets)).toEqual(WITHOUT_LINKS);
  });

  it("stays while the registry does not answer", async () => {
    const app = deployment({ expires_at: undefined });
    await app.worker();
    const sockets = hibernate(app, await everybody(app));
    app.kv.broken = true;
    vi.advanceTimersByTime(KV_REFRESH_S * 1000);
    await app.ring();
    expect(new Set(Object.values(fates(sockets)))).toEqual(new Set(["stays"]));
  });

  it("ends when the session is shown to fewer, and another role in it is left", async () => {
    const app = deployment({ visibility: "public" });
    const sockets = { ...(await everybody(app)), "one of another tenant": await come(app, "alice of another tenant") };
    const change = async (visibility: string) => {
      const token = await tokenFor("root", ["admin"]);
      const answer = await app.ask("/api/sessions/s1", { method: "PATCH", token, body: { visibility } });
      expect(answer.status).toBe(200);
    };
    await change("operator");
    const all = Object.fromEntries(Object.keys(sockets).map((name) => [name, "stays"]));
    expect(fates(sockets)).toEqual({ ...all, "one of another tenant": CHANGED });
    const bob = await come(app, "bob");
    await change("private");
    expect(fateOf(bob)).toEqual(CHANGED);
    // With the link to watch he typed by his own right, and that is gone.
    expect(fates(sockets)).toEqual({
      ...all,
      "one of another tenant": CHANGED,
      "bob, with a link to watch": CHANGED,
    });
  });

  it("whose opener is not written down ends when anything changes", async () => {
    const app = deployment();
    const socket = await come(app, "alice");
    socket.serializeAttachment("browser:operator:s1");
    await changeLinks(app);
    expect(fateOf(socket)).toEqual(CHANGED);
  });

  it("is left by those who went before anybody is told", async () => {
    const app = deployment();
    const [first, second, alice] = [
      await come(app, "nobody", "watch"),
      await come(app, "nobody", "drive"),
      await come(app, "alice"),
    ];
    for (const socket of [first, second, alice]) {
      socket.take();
    }
    await changeLinks(app);
    expect([first.sent, second.sent]).toEqual([[], []]);
  });

  it("gives back the hijack that it had", async () => {
    const app = deployment();
    const worker = await app.worker();
    const [guest, alice] = [await come(app, "nobody", "drive"), await come(app, "alice")];
    const before = attachmentFields(guest);
    await app.say(guest, { type: "hijack_request" });
    // It is still written down who is there.
    expect(attachmentFields(guest)).toEqual({ ...before, hijack_id: expect.any(String) });
    worker.take();
    alice.take();
    await changeLinks(app);
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume" }]);
    expect(alice.takeTypes()).toContain("hijack_state");
  });

  it("whose link nobody has is not looked after", async () => {
    const app = deployment({ expires_at: undefined });
    const worker = await app.worker();
    const [first, alice] = [await come(app, "alice"), await come(app, "alice")];
    // This one is from before it was written down who opened it.
    first.serializeAttachment("browser:operator:s1");
    const get = vi.spyOn(app.kv, "get");
    const ringLater = async (): Promise<number> => {
      vi.advanceTimersByTime(KV_REFRESH_S * 1000);
      get.mockClear();
      await app.ring();
      return get.mock.calls.length;
    };
    const without = await ringLater();
    expect([fateOf(first), fateOf(alice), fateOf(worker)]).toEqual(["stays", "stays", "stays"]);
    await come(app, "nobody", "watch");
    expect(await ringLater()).toBe(without + 1);
  });

  it("does nothing more once it is closed", async () => {
    const app = deployment();
    const worker = await app.worker();
    const guest = await come(app, "nobody", "drive");
    worker.take();
    const send = vi.spyOn(worker, "send").mockImplementationOnce(() => guest.close(LINK_ENDED?.[0]?.code));
    await app.runtime.webSocketMessage(
      guest,
      encodeControlFrame({ type: "hijack_request" }) + encodeControlFrame({ type: "hijack_release" }),
    );
    expect(send).toHaveBeenCalledTimes(1);
  });

  it("is not opened with a link that ended while the door was held", async () => {
    const app = deployment();
    const verify = crypto.subtle.verify.bind(crypto.subtle);
    vi.spyOn(crypto.subtle, "verify").mockImplementationOnce(async (...signed: Parameters<typeof verify>) => {
      await changeLinks(app);
      return await verify(...signed);
    });
    const asked = await shown("alice of another tenant", "drive");
    expect((await app.upgrade("/ws/browser/s1/term", asked)).status).toBe(404);
    expect(app.ctx.sockets).toEqual([]);
  });
});

describe("a lease", () => {
  const acquire = async (app: Deployment, who: string, link: Link): Promise<string> => {
    const asked = { method: "POST", body: { lease_s: 600 }, ...(await shown(who, link)) };
    const response = await app.ask("/worker/s1/hijack/acquire", asked);
    expect(response.status).toBe(200);
    return ((await response.json()) as { hijack_id: string }).hijack_id;
  };
  const isHeld = async (app: Deployment): Promise<unknown> =>
    ((await (await app.ask("/api/sessions/s1", await shown("alice", null))).json()) as { hijacked: unknown }).hijacked;

  it.each([
    ["nobody", "drive", false],
    ["bob", "drive", false],
    ["an admin of the tenant", "drive", true],
    ["an admin of the tenant", null, true],
  ] as const)("of %s with the link %s stays held without the links: %s", async (who, link, stays) => {
    for (const sleeps of [false, true]) {
      const app = deployment();
      let worker = await app.worker();
      const watcher = await come(app, "alice");
      await acquire(app, who, link);
      if (sleeps) {
        worker = hibernate(app, { worker }).worker as FakeSocket;
      }
      worker.take();
      watcher.take();
      await changeLinks(app);
      expect(await isHeld(app)).toBe(stays);
      expect(worker.take()).toMatchObject(stays ? [] : [{ action: "resume", owner: "access_withdrawn" }]);
      if (!sleeps) {
        expect(watcher.take()).toMatchObject(stays ? [] : [{ type: "hijack_state", hijacked: false }]);
      }
    }
  });

  it("ends when the link expires that it was taken with", async () => {
    const app = deployment();
    await app.worker();
    await acquire(app, "nobody", "drive");
    expect(app.ctx.alarmAt).toBe((NOW + EXPIRES_IN_S) * 1000 + 1);
    vi.advanceTimersByTime(EXPIRES_IN_S * 1000 + 1);
    await app.ring();
    expect(await isHeld(app)).toBe(false);
  });

  it("of somebody else is not ended for one that a guest had", async () => {
    const app = deployment();
    await app.worker();
    const id = await acquire(app, "nobody", "drive");
    const { headers = {} } = await shown("nobody", "drive");
    expect((await app.ask(`/worker/s1/hijack/${id}/release`, { method: "POST", headers })).status).toBe(200);
    await acquire(app, "an admin of the tenant", null);
    await changeLinks(app);
    expect(await isHeld(app)).toBe(true);
  });

  it("is not granted by a link that ended meanwhile", async () => {
    const app = deployment();
    const worker = await app.worker();
    worker.take();
    const { headers = {} } = await shown("nobody", "drive");
    let sent: () => void = () => undefined;
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        sent = () => controller.close();
      },
    });
    const asked = { method: "POST", headers, body, duplex: "half" } as RequestInit;
    const answer = app.runtime.fetch(new Request(`${ORIGIN}/worker/s1/hijack/acquire`, asked));
    await new Promise((resolve) => setImmediate(resolve));
    await changeLinks(app);
    sent();
    const refusal = await answer;
    expect([refusal.status, await refusal.json()]).toEqual([403, { error: "forbidden" }]);
    expect(worker.take()).toEqual([]);
  });
});
