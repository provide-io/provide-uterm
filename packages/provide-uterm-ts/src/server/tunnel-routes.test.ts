//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions that are shared by a tunnel, over plain requests: how one is made, and what its links are good for. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { coerceServerConfig } from "../serverconfig/index.ts";
import { loadGolden, loadSpec } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, bearer, NOW, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { as, built, CAROL, follow, roleOf, sharing } from "../testing/sharing.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { upgradeCaller } from "./request-auth.ts";
import { matchesShape } from "./route-binding.ts";
import { type Known, linkHolder, sharedSession, withLink } from "./share-link.ts";
import { tunnelsOf } from "./tunnels.ts";

const diagnostics = loadSpec<Record<string, Record<string, never>>>("tunnel_diagnostics.json");

type Link = "share" | "control";

const {
  tunnel_links: LINKS,
  tunnel_ttl: TTL,
  quick_connect: CONNECTED,
} = loadGolden<{
  tunnel_links: {
    requests: { method: string; path: string; body: unknown }[];
    cases: { link: Link | null; who: Record<string, string>; role: string | null; statuses: number[] }[];
  };
  tunnel_ttl: { name: string; body: string; status: number; detail: string | null; lifetime_s: number | null }[];
  quick_connect: { name: string; payload: Record<string, unknown> }[];
}>("security_requests_golden.json");
const { share_paths: SHARE_PATHS } = loadGolden<{
  share_paths: { app_path: string; path: string; session: string | null }[];
}>("security_identity_golden.json");

describe("what the holder of a link may do", () => {
  const isServed = ({ method, path }: { method: string; path: string }) =>
    serve().app.routes.some((one) => one.method === method && matchesShape(path, one.template));

  it.each(LINKS.cases)("$link, $who", async ({ link, who, role, statuses }) => {
    const seen: number[] = [];
    for (const { method, path, body } of LINKS.requests.filter(isServed)) {
      const { server, links } = await sharing();
      const headers = { ...who, ...(link === null ? {} : links[link]) };
      let asked = path;
      if (path.includes("{lease}")) {
        const lease = await ask(server, "POST", `/worker/s1/hijack/acquire`, {}, CAROL);
        asked = asked.replace("{lease}", lease.body.hijack_id);
      }
      seen.push((await ask(server, method, asked, body ?? undefined, headers)).status);
    }
    expect(seen).toEqual(statuses.filter((_status, index) => isServed(LINKS.requests[index] as never)));
    const { server, links } = await sharing();
    expect(await roleOf(server, "s1", { ...who, ...(link === null ? {} : links[link]) })).toBe(role);
  });

  it("is judged at the paths of its session only", async () => {
    for (const { app_path, path, session } of SHARE_PATHS) {
      const { ui } = coerceServerConfig({ ui: { app_path } }) as { ui: { app_path: string } };
      expect([path, sharedSession(path, ui.app_path)]).toEqual([path, session ?? undefined]);
    }
  });

  it("is what somebody who signed in acquires by it: theirs, and not anybody's who has it", async () => {
    const { server, links } = await sharing();
    const bob = { ...links.control, ...as("bob", "viewer") };
    const acquire = async (headers: Record<string, string>) =>
      `/worker/s1/hijack/${(await ask(server, "POST", `/worker/s1/hijack/acquire`, {}, headers)).body.hijack_id}`;
    const lease = await acquire(bob);
    expect((await ask(server, "POST", `${lease}/release`, {}, links.control)).status).toBe(403);
    for (const [what, body] of [
      ["send", { keys: "ls\r" }],
      ["step", {}],
      ["heartbeat", {}],
      ["release", {}],
    ] as const) {
      expect([what, (await ask(server, "POST", `${lease}/${what}`, body, bob)).status]).toEqual([what, 200]);
    }
  });

  it("ends with the tokens, or when they are given anew", async () => {
    const { server, links } = await sharing();
    const alice = as("alice", "operator");
    const looks = async (held: Record<string, string>) =>
      (await ask(server, "GET", `/api/sessions/s1`, undefined, held)).status;
    expect(await looks(links.share)).toBe(200);
    const { status, body } = await ask(server, "POST", `/api/tunnels/s1/tokens/rotate`, undefined, alice);
    expect(status).toBe(200);
    expect([await looks(links.share), await looks(links.control)]).toEqual([401, 401]);
    const { held } = await follow(server, body.control_url);
    expect(await looks(held)).toBe(200);
    const revoked = await ask(server, "DELETE", `/api/tunnels/s1/tokens`, undefined, alice);
    expect(revoked).toEqual({ status: 200, body: { ok: true, session_id: "s1" } });
    expect(await looks(held)).toBe(401);
    expect(await ask(server, "POST", `/api/tunnels/s1/tokens/rotate`, undefined, alice)).toEqual({
      status: 404,
      body: { detail: `no tunnel tokens for s1` },
    });
  });
});

/** What is asked of a server on which nobody shares anything yet. */
const tunnel = (server: BootstrappedServer, body: unknown = {}, headers = OPERATOR) =>
  ask(server, "POST", "/api/tunnels", body, headers);

describe("whoever has a link", () => {
  it("is nobody who signed in, and of one session", () => {
    const nobody = { roles: new Set(["viewer"]), tenant_id: null };
    expect(linkHolder("s1", "share")).toMatchObject({
      ...nobody,
      subject_id: "share:s1:viewer",
      scopes: new Set(["session.read"]),
      tunnel_share: true,
      admin_session_scope: null,
    });
    expect(linkHolder("s1", "control")).toMatchObject({
      subject_id: "share:s1:operator",
      roles: new Set(["admin"]),
      scopes: new Set(["*"]),
      admin_session_scope: "s1",
    });
  });

  it.each([
    ["share", "viewer"],
    ["control", "operator"],
  ] as const)("has the part of it in the session: %s", async (link, role) => {
    const { app } = built(() => serve([{ session_id: "s1" }]));
    const tunnels = tunnelsOf(app);
    const grant = tunnels.open("s1", { type: "terminal", ttlS: 60, clientAddress: undefined });
    const token = tunnels.redeem("s1", grant[`${link}Invite`])?.tunnelToken as string;
    const own = linkHolder("x", "share");
    const known = (path: string, cookie: string) => withLink(app, { headers: new Headers({ cookie }) }, path, own);
    expect(known("/app/session/s1", `uterm_tunnel_s1=${token}`)).toEqual({
      principal: { ...own, link: linkHolder("s1", link) },
      share: { role, token },
    });
    expect(known("/app/session/s1", "")).toEqual({ principal: own });
    expect(known("/app/", `uterm_tunnel_undefined=${token}; uterm_tunnel_=${token}`)).toEqual({ principal: own });
  });

  it("is looked for only where there is a token, or the log would tell of attempts that nobody made", () => {
    const { logger, events } = recording();
    const { app } = built(() => serve([{ session_id: "s1" }], {}, { logger }));
    tunnelsOf(app).open("s1", { type: "terminal", ttlS: 60, clientAddress: undefined });
    const own = linkHolder("x", "share");
    const refused = () => events("tunnel_token_validation_failed");
    for (const cookie of ["", "uterm_tunnel_s1="]) {
      expect(withLink(app, { headers: new Headers({ cookie }) }, "/app/session/s1", own)).toEqual({ principal: own });
    }
    expect(tunnelsOf(app).admitsAgent("s1", "", undefined)).toBe(false);
    expect(refused()).toEqual([]);
    withLink(app, { headers: new Headers({ cookie: "uterm_tunnel_s1=guess" }) }, "/app/session/s1", own);
    expect(refused()).toHaveLength(1);
  });

  it("has it at the paths of the session, wherever the pages are", () => {
    expect(sharedSession("/pages/session/s1", "/pages")).toBe("s1");
    expect(sharedSession("/elsewhere/session/s1", "/pages")).toBeUndefined();
    expect(sharedSession("/page/session/s1", "/app")).toBeUndefined();
  });
});

describe("a tunnel that is made", () => {
  it("is a private session of the caller's, with two links and a token", async () => {
    const { logger, lines, events } = recording();
    const server = serve([], { server: { public_base_url: "https://box.example/" } }, { logger });
    const { status, body } = await tunnel(server, { display_name: " build ", tunnel_type: "http" });
    const id = body.tunnel_id;
    expect([status, body]).toEqual([
      200,
      {
        tunnel_id: expect.stringMatching(/^tunnel-[0-9a-f]{12}$/),
        display_name: "build",
        tunnel_type: "http",
        ws_endpoint: `wss://box.example/tunnel/${id}`,
        worker_token: expect.stringMatching(/^[\w-]{43}$/),
        share_url: expect.stringMatching(new RegExp(`^https://box\\.example/s/${id}\\?invite=[\\w-]{43}$`)),
        control_url: expect.stringMatching(new RegExp(`^https://box\\.example/s/${id}\\?invite=[\\w-]{43}$`)),
        expires_at: NOW + 3600,
      },
    ]);
    const session = await ask(server, "GET", `/api/sessions/${id}`, undefined, OPERATOR);
    expect(server.registry.definition(id)).toMatchObject({
      connector_config: { tunnel_type: "http" },
      ephemeral: true,
    });
    expect(session.body).toMatchObject({
      auto_start: false,
      display_name: "build",
      connector_type: "websocket",
      input_mode: "open",
      visibility: "private",
      owner: "olga",
      recording_enabled: true,
      lifecycle_state: "stopped",
    });
    expect((await ask(server, "GET", `/api/sessions/${id}`, undefined, VIEWER)).status).toBe(403);
    expect(events("tunnel.create")).toEqual([]);
    const audited = events("audit_event").filter(({ action }) => action === "tunnel.create");
    expect(audited).toMatchObject([{ session_id: id, detail: { tunnel_type: "http", ttl_s: 3600 } }]);
    const said = JSON.stringify(lines);
    for (const secret of [body.worker_token, ...[body.share_url, body.control_url].map((url) => url.split("=")[1])]) {
      expect(said).not.toContain(secret);
    }
  });

  it("has a name and a kind when it is given none", async () => {
    const { body } = await tunnel(serve([]), { display_name: "" });
    expect(body).toMatchObject({ display_name: "tunnel", tunnel_type: "terminal" });
  });

  it("is for who may make sessions", async () => {
    const server = serve([]);
    for (const path of ["/api/tunnels", "/api/connect"]) {
      expect(await ask(server, "POST", path, {}, VIEWER)).toEqual({
        status: 403,
        body: { detail: "insufficient privileges" },
      });
      expect((await ask(server, "POST", path, "[]", OPERATOR)).status).toBe(422);
    }
    expect((await ask(server, "GET", "/api/sessions")).body).toEqual([]);
  });

  it.each(TTL)(
    "lives as long as it is asked to, within reason: $name",
    async ({ body, status, detail, lifetime_s }) => {
      const answer = await tunnel(serve([]), body);
      expect(answer.status).toBe(status);
      if (detail === null) {
        expect(answer.body.expires_at - NOW).toBe(lifetime_s);
      } else {
        expect(answer.body).toEqual({ detail });
      }
    },
  );

  it("goes when its session goes, and its links with it", async () => {
    const server = serve([]);
    const { body } = await tunnel(server);
    const { held } = await follow(server, body.share_url);
    expect((await ask(server, "DELETE", `/api/sessions/${body.tunnel_id}`)).status).toBe(200);
    expect(await follow(server, body.control_url)).toMatchObject({ status: 403, detail: "invalid or expired invite" });
    await ask(server, "POST", "/api/sessions", { session_id: body.tunnel_id });
    expect((await ask(server, "GET", `/api/sessions/${body.tunnel_id}`, undefined, held)).status).toBe(401);
  });

  it("is rotated and revoked by its owner and an admin, and by nobody else", async () => {
    const { logger, events } = recording();
    const server = serve([], {}, { logger });
    const { body } = await tunnel(server);
    const rotate = `/api/tunnels/${body.tunnel_id}/tokens/rotate`;
    const revoke = `/api/tunnels/${body.tunnel_id}/tokens`;
    const another = bearer("oscar", ["operator"]);
    expect((await ask(server, "POST", rotate, undefined, another)).status).toBe(403);
    expect((await ask(server, "DELETE", revoke, undefined, another)).status).toBe(403);
    const again = await ask(server, "POST", rotate);
    expect([again.status, Object.keys(again.body).sort()]).toEqual([
      200,
      ["control_url", "expires_at", "share_url", "tunnel_id", "worker_token", "ws_endpoint"],
    ]);
    expect(again.body.worker_token).not.toBe(body.worker_token);
    expect(await follow(server, body.share_url)).toMatchObject({ status: 403, detail: "invalid or expired invite" });
    expect((await ask(server, "DELETE", revoke)).status).toBe(200);
    expect(await ask(server, "POST", "/api/tunnels/none/tokens/rotate")).toEqual({
      status: 404,
      body: { detail: "unknown session: none" },
    });
    const audited = events("audit_event").filter(({ action }) => String(action).startsWith("tunnel.tokens."));
    expect(audited.map(({ action, session_id }) => [action, session_id])).toEqual([
      ["tunnel.tokens.rotate", body.tunnel_id],
      ["tunnel.tokens.revoke", body.tunnel_id],
    ]);
    expect(events("tunnel_token_revoked")).toEqual([{ session_id: body.tunnel_id, found: true }]);
    // Nothing to take away, and nobody whose it is.
    expect((await ask(server, "DELETE", "/api/tunnels/none/tokens", undefined, VIEWER)).status).toBe(200);
  });
});

describe("a link that is followed", () => {
  it("is good once, and leaves its token in a cookie that no script reads", async () => {
    const server = serve([]);
    const { body } = await tunnel(server);
    const { tunnel_id: id } = body;
    const first = await follow(server, body.share_url);
    expect(first).toMatchObject({ status: 302, location: `/app/session/${id}` });
    expect(first.cookie).toMatch(new RegExp(`^uterm_tunnel_${id}=[\\w-]{43}; HttpOnly; Path=/; SameSite=lax; Secure$`));
    expect(await follow(server, body.share_url)).toMatchObject({
      status: 403,
      cookie: null,
      detail: "invalid or expired invite",
    });
    expect((await follow(server, body.control_url)).location).toBe(`/app/operator/${id}`);
  });

  it("leads to the page for what is shared, below the mount, as the configuration has the cookie", async () => {
    const server = serve([], { ui: { app_path: "/" }, tunnel: { cookie_secure: false, cookie_samesite: "strict" } });
    const { body } = await tunnel(server, { tunnel_type: "http" });
    const { cookie, location } = await follow(server, body.share_url, { "x-forwarded-proto": "https" });
    expect(location).toBe(`/inspect/${body.tunnel_id}`);
    expect(cookie).toMatch(/; HttpOnly; Path=\/; SameSite=strict$/);
  });

  it("asks nobody who they are, and tells nobody what there is", async () => {
    const server = serve([{ session_id: "s1" }]);
    for (const [path, location] of [
      ["/s/s1", "/app/session/s1"],
      ["/s/none", "/app/session/none"],
      ["/s/%C3%A9?invite=", "/app/session/%C3%A9"],
    ] as const) {
      expect(await follow(server, path)).toMatchObject({ status: 302, location, cookie: null });
    }
    expect(await follow(server, "/s/s1?invite=x")).toMatchObject({ status: 403, detail: "invalid or expired invite" });
    expect(await follow(server, "/s/a.b")).toMatchObject({ status: 422, detail: "invalid route path parameters" });
  });

  it("is worth nothing for another session, nor when its tokens are others by now", async () => {
    const { server, app } = built(() => serve([{ session_id: "s1" }, { session_id: "s2" }]));
    const request = { type: "terminal", ttlS: 60, clientAddress: undefined };
    const { shareInvite } = tunnelsOf(app).open("s1", request);
    tunnelsOf(app).open("s2", request);
    expect((await follow(server, `/s/s2?invite=${shareInvite}`)).detail).toBe("invalid or expired invite");
    // Used up by that.
    expect((await follow(server, `/s/s1?invite=${shareInvite}`)).detail).toBe("invalid or expired invite");
  });
});

describe("a connection in one request", () => {
  it.each(CONNECTED)("shows nothing of $name", async ({ payload }) => {
    const { logger, lines, events } = recording();
    const server = serve([], {}, { logger });
    const { status, body } = await ask(server, "POST", "/api/connect", payload, OPERATOR);
    expect(status).toBe(200);
    expect(events("audit_event").filter(({ action }) => action === "session.create")).toMatchObject([
      { session_id: body.session_id, detail: { connector_type: payload.connector_type, ephemeral: true } },
    ]);
    expect(body).toMatchObject({
      session_id: expect.stringMatching(/^connect-[0-9a-f]{12}$/),
      url: `/app/session/${body.session_id}`,
      display_name: payload.connector_type,
      connector_type: payload.connector_type,
      input_mode: "open",
      auto_start: true,
      visibility: "private",
      owner: "olga",
      tags: [],
    });
    expect(JSON.stringify(lines)).not.toContain("hunter2");
    await ask(server, "DELETE", `/api/sessions/${body.session_id}`);
  });

  it("takes what it is given for the session, but not whose it is or who sees it", async () => {
    const server = serve([]);
    const { body } = await ask(
      server,
      "POST",
      "/api/connect",
      {
        connector_type: "shell",
        display_name: " box ",
        input_mode: "hijack",
        tags: [" a ", "", 1],
        recording_enabled: 1,
        motd: "hello",
        owner: "root",
        visibility: "public",
        ephemeral: false,
        auto_start: false,
      },
      OPERATOR,
    );
    expect(server.registry.definition(body.session_id)).toMatchObject({
      connector_config: { motd: "hello" },
      ephemeral: true,
    });
    expect(Object.keys(server.registry.definition(body.session_id)?.connector_config ?? {})).toEqual(["motd"]);
    expect(body).toMatchObject({
      display_name: "box",
      connector_type: "shell",
      input_mode: "hijack",
      tags: ["a", "1"],
      recording_enabled: true,
      owner: "olga",
      visibility: "private",
      auto_start: true,
    });
    await ask(server, "DELETE", `/api/sessions/${body.session_id}`);
    const plain = await ask(server, "POST", "/api/connect", { connector_type: "shell", tags: "a" });
    expect(plain.body).toMatchObject({ tags: [], display_name: "shell" });
    await ask(server, "DELETE", `/api/sessions/${plain.body.session_id}`);
  });

  it("goes nowhere it may not go", async () => {
    const server = serve([]);
    const refused = await ask(server, "POST", "/api/connect", { host: "169.254.169.254", username: "root" });
    expect(refused.status).toBe(422);
    expect(refused.body.detail).toContain("169.254.169.254");
    expect((await ask(server, "POST", "/api/connect", { connector_type: "none" })).status).toBe(422);
    expect((await ask(server, "GET", "/api/sessions")).body).toEqual([]);
  });
});

describe("the tokens of a tunnel", () => {
  it("expire, are told apart, and are forgotten in time", async () => {
    let now = NOW;
    const { logger, events } = recording();
    const { server, links, grant } = await sharing({}, { now: () => now, logger });
    const looks = async (headers: Record<string, string>) =>
      (await ask(server, "GET", "/api/sessions/s1", undefined, headers)).status;
    expect(await looks({ cookie: `uterm_tunnel_s1=${grant.workerToken}` })).toBe(401);
    expect(await looks({ cookie: "uterm_tunnel_s1=" })).toBe(401);
    expect(events("tunnel_token_validation_failed")).toEqual([]);
    expect(await looks({ cookie: "uterm_tunnel_s1=guess" })).toBe(401);
    expect(events("tunnel_token_validation_failed")).toEqual([diagnostics.tunnel_token_validation_failed]);
    expect(await looks({ cookie: links.share.cookie.replace("s1", "s2") })).toBe(401);
    now = NOW + 3600;
    expect(await looks(links.share)).toBe(200);
    now += 0.5;
    expect(await looks(links.share)).toBe(401);
    expect(events("tunnel_token_expired")).toEqual([diagnostics.tunnel_token_expired]);
  });

  it("are swept with the invites nobody used", async () => {
    let now = NOW;
    const { logger, events } = recording();
    const { server, app } = built(() => serve([{ session_id: "s1" }], {}, { now: () => now, logger }));
    const tunnels = tunnelsOf(app);
    const { shareInvite } = tunnels.open("s1", { type: "terminal", ttlS: 3600, clientAddress: undefined });
    const ends = () => app.shareEnds.map((endOf) => endOf("s1"));
    tunnels.sweep();
    expect(ends()).toEqual([NOW + 3600]);
    now += 301;
    tunnels.sweep();
    // It is gone, and not only too old.
    now = NOW;
    expect(tunnels.redeem("s1", shareInvite)).toBeUndefined();
    expect(ends()).toEqual([NOW + 3600]);
    now = NOW + 3600;
    tunnels.sweep();
    expect(ends()).toEqual([NOW + 3600]);
    expect(events("tunnel_token_expired")).toEqual([]);
    now += 0.5;
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const stop = await server.app.start();
    await vi.advanceTimersByTimeAsync(60_000);
    await stop();
    expect(ends()).toEqual([undefined]);
    expect(events("tunnel_token_expired")).toEqual([{ swept: true }]);
    expect(tunnels.typeOf("s1")).toBeUndefined();
  });

  it("open the tunnel to the program that shares, and nothing else to it", async () => {
    const { app } = built(() => serve([{ session_id: "s1" }]));
    const request = { type: "terminal", ttlS: 60, clientAddress: undefined };
    const { workerToken } = tunnelsOf(app).open("s1", request);
    tunnelsOf(app).open("s2", request);
    const knows = async (path: string, token = workerToken) => {
      const caller = { headers: new Headers({ authorization: `Bearer ${token}` }) };
      return ((await upgradeCaller(app, caller, path)) as Known).principal.subject_id;
    };
    expect(await knows("/tunnel/s1")).toBe("worker");
    expect(await knows("/tunnel/s1", "guess")).toBe("anonymous");
    for (const path of ["/tunnel/s2", "/tunnel/", "/ws/worker/s1/term", "/ws/browser/s1/term"]) {
      expect([path, await knows(path)]).toEqual([path, "anonymous"]);
    }
  });

  it("are bound to the address they were made for, where that is asked for", async () => {
    for (const [binding, elsewhere] of [
      [true, 401],
      [false, 200],
    ] as const) {
      const { logger, events } = recording();
      const server = serve([], { tunnel: { ip_binding: binding } }, { logger });
      const made = await server.app.handle(
        new Request("http://127.0.0.1/api/tunnels", {
          method: "POST",
          headers: { ...OPERATOR, "content-type": "application/json" },
          body: "{}",
        }),
        "192.0.2.1",
      );
      const { tunnel_id: id, share_url } = await made.json();
      const { held } = await follow(server, share_url);
      const from = async (address?: string) =>
        (await server.app.handle(new Request(`http://127.0.0.1/api/sessions/${id}`, { headers: held }), address))
          .status;
      expect([await from("192.0.2.1"), await from("192.0.2.2"), await from()]).toEqual([200, elsewhere, elsewhere]);
      expect(events("tunnel_token_ip_mismatch")).toEqual(
        binding ? [diagnostics.tunnel_token_ip_mismatch, diagnostics.tunnel_token_ip_mismatch] : [],
      );
    }
  });
});
