//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import { Deployment, ORIGIN, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import {
  INVITE_REDEEM_HEADER,
  INVITE_REDEEM_PREFIX,
  INVITE_REDEEM_PROVENANCE,
  KV_REFRESH_S,
  WORKER_ID_PREFIXES,
} from "./index.ts";
import { seal } from "./invitations.ts";

const START = 1_800_000_000;

beforeEach(() => {
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
  stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const REFUSED = [404, { error: "not_found" }];
const LEASE_S = 300;

/** The entry of a tunnel that was just made. */
const TUNNEL = {
  owner: "ann",
  visibility: "private",
  share_page: "inspect",
  worker_token_hash: hashToken("agent"),
  share_token_hash: hashToken("look"),
  control_token_hash: hashToken("drive"),
  expires_at: START + 3600,
  share_invite_hash: hashToken("come-look"),
  share_invite_token: seal("look", "come-look"),
  share_invite_expires_at: START + LEASE_S,
  control_invite_hash: hashToken("come-drive"),
  control_invite_token: seal("drive", "come-drive"),
  control_invite_expires_at: START + LEASE_S,
};

function tunnel(entry: Record<string, unknown> = {}): Deployment {
  const app = new Deployment();
  app.register({ ...TUNNEL, ...entry });
  return app;
}

/** Ask as the Worker does. */
async function tell(app: Deployment, action: string, body: unknown, more: RequestInit = {}): Promise<unknown> {
  const asked = new Request(`${ORIGIN}${INVITE_REDEEM_PREFIX}s1/${action}`, {
    method: "POST",
    headers: { [INVITE_REDEEM_HEADER]: INVITE_REDEEM_PROVENANCE },
    body: JSON.stringify(body),
    ...more,
  });
  const response = await app.runtime.fetch(asked);
  await app.ctx.settle();
  return [response.status, await response.json()];
}

const redeem = (app: Deployment, invite: unknown) => tell(app, "redeem", { invite });

/** Whether the agent of the tunnel is let in. */
async function letsIn(app: Deployment, token: string): Promise<boolean> {
  const headers = { Upgrade: "websocket" };
  return (await app.ask("/ws/worker/s1/term", { token, headers })).status === 101;
}

describe("an invitation", () => {
  it.each([
    ["come-look", { page: "inspect", role: "viewer", token: "look" }],
    ["come-drive", { page: "operator", role: "operator", token: "drive" }],
  ])("is good for one guest: %s", async (invite, guest) => {
    const app = tunnel();
    expect(await redeem(app, invite)).toEqual([200, guest]);
    expect(await redeem(app, invite)).toEqual(REFUSED);
    app.evict();
    expect(await redeem(app, invite)).toEqual(REFUSED);
    // The other one is still there, and there may be new ones.
    const other = invite === "come-look" ? "come-drive" : "come-look";
    expect(await redeem(app, other)).toMatchObject([200, {}]);
    app.register({
      ...TUNNEL,
      share_invite_hash: hashToken("again"),
      share_invite_token: seal("look", "again"),
      control_invite_hash: hashToken("again"),
      control_invite_token: seal("drive", "again"),
    });
    expect(await redeem(app, "again")).toMatchObject([200, { token: "drive" }]);
    expect(await redeem(app, "again")).toMatchObject([200, { token: "look" }]);
    expect(await redeem(app, "again")).toEqual(REFUSED);
  });

  it("shows the session where nothing else is said", async () => {
    expect(await redeem(tunnel({ share_page: undefined }), "come-look")).toMatchObject([200, { page: "session" }]);
  });

  it.each([
    ["made up", "come", {}],
    ["not there", undefined, {}],
    ["empty", "", { share_invite_hash: hashToken(""), share_invite_token: seal("look", "") }],
    ["no text", 7, {}],
    ["over", "come-look", { share_invite_expires_at: START - 1 }],
    ["taken back", "come-look", { share_invite_hash: undefined }],
    ["without a token", "come-look", { share_invite_token: undefined }],
    ["with a token that is not sealed", "come-look", { share_invite_token: "look" }],
    ["with a token that is sealed for another", "come-look", { share_invite_token: seal("look", "come-drive") }],
    ["for a token that is no more", "come-look", { share_token_hash: hashToken("other") }],
    ["for a token that was revoked", "come-look", { share_token_hash: null }],
    ["to a tunnel that was revoked", "come-look", { revoked: true }],
    ["to a tunnel whose time is over", "come-look", { expires_at: START - 1 }],
  ])("is refused when it is %s", async (_name, invite, entry) => {
    const app = tunnel(entry);
    expect(await redeem(app, invite)).toEqual(REFUSED);
    expect(app.ctx.rows("tunnel_invite_state")).toBe(0);
  });

  it("is good until the very end, and without one", async () => {
    expect(await redeem(tunnel({ share_invite_expires_at: START, expires_at: START }), "come-look")).toMatchObject([
      200,
      {},
    ]);
    for (const none of [undefined, null]) {
      const endless = tunnel({ share_invite_expires_at: none, expires_at: none });
      expect(await redeem(endless, "come-look")).toMatchObject([200, {}]);
    }
  });

  it("is refused while the registry says nothing", async () => {
    const app = tunnel();
    app.kv.broken = true;
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    app.kv.broken = false;
    app.kv.entries.clear();
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    app.env.SESSION_REGISTRY = undefined as never;
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
  });

  it("is refused once the tokens were changed, whatever the registry still shows", async () => {
    const app = tunnel({ credentials_at: START - 1 });
    expect(await tell(app, "credentials", { credentials_at: START })).toEqual([200, { ok: true }]);
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    app.register({ ...TUNNEL, credentials_at: START });
    expect(await redeem(app, "come-look")).toMatchObject([200, {}]);
    // Neither forgets what the other kept.
    app.evict();
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    expect(await tell(app, "credentials", { credentials_at: START + 1 })).toEqual([200, { ok: true }]);
    app.register({ ...TUNNEL, credentials_at: START + 1 });
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
  });

  it("is refused to a session that is deleted, also while it is looked up", async () => {
    const app = tunnel();
    const token = await tokenFor("ann", ["operator"]);
    const read = app.kv.get.bind(app.kv);
    vi.spyOn(app.kv, "get").mockImplementationOnce(async (key) => {
      const entry = await read(key);
      expect((await app.ask("/api/sessions/s1", { method: "DELETE", token })).status).toBe(200);
      return entry;
    });
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
    expect(await tell(app, "credentials", { credentials_at: START })).toEqual(REFUSED);
  });
});

describe("a session that is to end", () => {
  it("is ended if there is one", async () => {
    const app = new Deployment();
    app.kv.entries.clear();
    expect(await tell(app, "end", { listed: false })).toEqual(REFUSED);
    expect(await tell(app, "end", { listed: true })).toEqual([200, { ok: true }]);
    expect(await tell(app, "end", { listed: false })).toEqual(REFUSED);
  });
});

describe("what is on its way to the registry", () => {
  /** Have an alarm write to the registry, which takes until it is let go. */
  async function writing(app: Deployment): Promise<() => Promise<void>> {
    let arrive: () => void = () => undefined;
    const put = app.kv.put.bind(app.kv);
    vi.spyOn(app.kv, "put").mockImplementationOnce(async (key, value) => {
      await new Promise<void>((resolve) => (arrive = resolve));
      await put(key, value);
    });
    const alarm = app.runtime.alarm();
    await settled();
    return async () => {
      arrive();
      await alarm;
    };
  }
  const settled = () => new Promise((resolve) => setImmediate(resolve));

  it.each([
    ["the tokens are changed", (app: Deployment) => tell(app, "credentials", { credentials_at: START + 60 })],
    ["the Worker ends the session", (app: Deployment) => tell(app, "end", { listed: true })],
    ["another login has the id", (app: Deployment) => tell(app, "login", { owner: "ann", visibility: "private" })],
    [
      "somebody deletes the session",
      async (app: Deployment) => {
        const asked = { method: "DELETE", token: await tokenFor("ann", ["operator"]) };
        expect((await app.ask("/api/sessions/s1", asked)).status).toBe(200);
      },
    ],
  ])("arrives before the Worker writes there because %s", async (_name, ask) => {
    const app = tunnel();
    await app.worker();
    // As the Worker made it, so there is something to write.
    app.register(TUNNEL);
    const arrive = await writing(app);
    let isAnswered = false;
    const asking = ask(app).then(() => (isAnswered = true));
    for (let round = 0; round < 10; round += 1) {
      await settled();
    }
    expect(isAnswered).toBe(false);
    await arrive();
    await asking;
  });
});

describe("tokens that are changed", () => {
  it("end at once, and stay ended while the registry shows the old ones", async () => {
    const app = tunnel();
    expect(await letsIn(app, "agent")).toBe(true);
    expect(await tell(app, "credentials", { credentials_at: START })).toEqual([200, { ok: true }]);
    expect(await letsIn(app, "agent")).toBe(false);
    app.evict();
    expect(await letsIn(app, "agent")).toBe(false);
    // Asked again as soon as it may have become others.
    vi.advanceTimersByTime(5000);
    app.register({ ...TUNNEL, credentials_at: START, worker_token_hash: hashToken("next") });
    expect(await letsIn(app, "agent")).toBe(false);
    expect(await letsIn(app, "next")).toBe(true);
  });

  it("are not brought back by an older change that comes late", async () => {
    const app = tunnel({ credentials_at: START });
    await tell(app, "credentials", { credentials_at: START + 5 });
    expect(await tell(app, "credentials", { credentials_at: START })).toEqual([200, { ok: true }]);
    expect(await letsIn(app, "agent")).toBe(false);
  });

  it("are not brought back by what is being written", async () => {
    const app = tunnel();
    await app.worker();
    const { kv } = app;
    vi.advanceTimersByTime(KV_REFRESH_S * 1000);
    let answer: () => void = () => undefined;
    const old = kv.entries.get("session:s1") as string;
    vi.spyOn(kv, "get").mockImplementationOnce(() => new Promise((resolve) => (answer = () => resolve(old))));
    kv.entries.clear();
    const alarm = app.runtime.alarm();
    const settled = () => new Promise((resolve) => setImmediate(resolve));
    await settled();
    let isTold = false;
    const telling = tell(app, "credentials", { credentials_at: START + 60 }).then(() => (isTold = true));
    await settled();
    expect(isTold).toBe(false);
    answer();
    await Promise.all([alarm, telling]);
    expect(kv.entries.size).toBe(0);
  });

  it("have the alarm put right what the Worker wrote of the session meanwhile", async () => {
    const app = tunnel({ lifecycle_state: "running", connected: true });
    await tell(app, "credentials", { credentials_at: START });
    expect(app.ctx.alarmAt).toBe((START + KV_REFRESH_S) * 1000);
    app.register({ ...TUNNEL, lifecycle_state: "running", connected: true, credentials_at: START });
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: false, lifecycle_state: "stopped" });
  });

  it.each([{}, { credentials_at: "1" }, { credentials_at: null }])("need a time: %j", async (body) => {
    const app = tunnel();
    expect(await tell(app, "credentials", body)).toEqual(REFUSED);
    expect(app.ctx.rows("tunnel_invite_state")).toBe(0);
  });
});

describe("what only the Worker asks", () => {
  it("is refused to anybody else, whoever they are", async () => {
    const app = tunnel();
    for (const headers of [{}, { [INVITE_REDEEM_HEADER]: "browser" }, { Authorization: "Bearer agent" }]) {
      expect(await tell(app, "redeem", { invite: "come-look" }, { headers })).toEqual(REFUSED);
    }
    expect(await tell(app, "elsewhere", { invite: "come-look" })).toEqual(REFUSED);
    expect(WORKER_ID_PREFIXES).not.toContain(INVITE_REDEEM_PREFIX);
  });

  it("is refused by the object of another session", async () => {
    const app = new Deployment("s2");
    app.register(TUNNEL);
    expect(await redeem(app, "come-look")).toEqual(REFUSED);
  });

  it("names the session to an object that does not know which it is", async () => {
    const app = new Deployment(null);
    app.register(TUNNEL);
    expect(await redeem(app, "come-look")).toMatchObject([200, {}]);
  });
});
