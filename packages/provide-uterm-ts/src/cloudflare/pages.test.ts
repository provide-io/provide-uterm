//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import { FakeAssets, MANIFEST_PATH } from "../testing/cf-assets.ts";
import { as, Edge } from "../testing/cf-edge.ts";
import { type Asked, ORIGIN, stubWorkerd } from "../testing/cf-session.ts";
import { handleRequest } from "./index.ts";
import { pageHtml } from "./pages.ts";

beforeEach(stubWorkerd);
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** A deployment with the frontend, and what somebody is shown of it. */
class Site extends Edge {
  readonly assets: FakeAssets;

  constructor(assets = new FakeAssets(), settings: Record<string, unknown> = {}) {
    super({ ASSETS: assets.binding, ...settings });
    this.assets = assets;
  }

  register(entry: Record<string, unknown>): void {
    this.kv.entries.set("session:s1", JSON.stringify({ session_id: "s1", ...entry }));
  }

  /** What the page at a path is started with. */
  async started(path: string, asked: Asked = {}): Promise<Record<string, unknown>> {
    const page = await (await this.ask(path, asked)).text();
    return JSON.parse(/<script type='application\/json' id='app-bootstrap'>(.*?)<\/script>/.exec(page)?.[1] as string);
  }
}

const cookie = (token: string, sessionId = "s1") => ({ headers: { Cookie: `uterm_tunnel_${sessionId}=${token}` } });

describe("a file of the frontend", () => {
  it("is anybody's, under the headers of every answer", async () => {
    const site = new Site();
    for (const [path, type, body] of [
      ["/assets/assets/main-1.js", "text/javascript; charset=utf-8", "main()"],
      ["/assets/assets/main-1.css", "text/css; charset=utf-8", "main {}"],
      ["/assets/hijack.html", "text/html; charset=utf-8", "<script src='./assets/hijack-1.js'></script>"],
      ["/hijack.html", "text/html; charset=utf-8", "<script src='./assets/hijack-1.js'></script>"],
      // What that page asks for, which its build takes to be beside it.
      ["/assets/hijack-1.js", "text/javascript; charset=utf-8", "hijack()"],
    ] as const) {
      const response = await site.ask(`${path}?v=1`);
      expect([path, response.status, response.headers.get("Content-Type"), await response.text()]).toEqual([
        path,
        200,
        type,
        body,
      ]);
      expect(response.headers.get("X-Content-Type-Options")).toBe("nosniff");
    }
    expect(site.asked).toEqual([]);
  });

  it("is not sent again to who has it", async () => {
    const site = new Site();
    const response = await site.ask("/assets/main-1.js", { headers: { "If-None-Match": '"1"' } });
    expect([response.status, await response.text()]).toEqual([304, ""]);
  });

  it("is asked for by its name alone", async () => {
    const site = new Site();
    await site.ask("/hijack.html?invite=secret", { method: "HEAD", ...cookie("guest") });
    const [asked] = site.assets.asked as [Request];
    expect([asked.method, asked.url, [...asked.headers]]).toEqual(["HEAD", `${ORIGIN}/hijack.html`, []]);
  });

  it("is not found when the build has none of that name", async () => {
    const site = new Site();
    for (const path of ["/nowhere.html", "/assets/nowhere.js", "/assets/", "/assets//elsewhere.test/x.js"]) {
      const response = await site.ask(path);
      expect([path, response.status, response.headers.get("Content-Type"), await response.text()]).toEqual([
        path,
        404,
        "text/plain; charset=utf-8",
        "not found",
      ]);
    }
    expect(new Set(site.assets.asked.map(({ url }) => new URL(url).origin))).toEqual(new Set([ORIGIN]));
    const bare = await new Edge().ask("/hijack.html");
    expect([bare.status, await bare.text()]).toEqual([404, "not found"]);
  });

  it("is only read", async () => {
    const site = new Site();
    for (const path of ["/hijack.html", "/assets/hijack.html"]) {
      const response = await site.ask(path, { method: "POST" });
      expect([response.status, response.headers.get("Allow"), await response.json()]).toEqual([
        405,
        "GET, HEAD",
        { error: "method not allowed" },
      ]);
    }
  });
});

describe("a page", () => {
  it("is for whoever signed in, and says what it is", async () => {
    const site = new Site();
    const viewer = await as("viewer");
    const common = { title: "Provide Terminal", app_path: "/app", assets_path: "/assets" };
    for (const [path, about] of [
      ["/", { page_kind: "dashboard" }],
      ["/app/", { page_kind: "dashboard" }],
      ["/app/connect", { page_kind: "connect" }],
      ["/app/session/s1", { page_kind: "session", session_id: "s1", surface: "user" }],
      ["/app/operator/s1", { page_kind: "operator", session_id: "s1", surface: "operator" }],
      ["/app/replay/s1", { page_kind: "replay", session_id: "s1", surface: "operator" }],
      ["/app/inspect/s1", { page_kind: "inspect", session_id: "s1", surface: "operator" }],
    ] as const) {
      expect(await site.told(path)).toEqual([401, { error: "authentication required" }]);
      expect(await site.started(path, viewer)).toEqual({ ...common, ...about });
    }
    expect(site.asked).toEqual([]);
  });

  it("loads the files of the build, and what is elsewhere only as it is known", async () => {
    const response = await new Site().ask("/", await as("viewer"));
    const page = await response.text();
    expect([response.status, response.headers.get("Content-Type"), response.headers.get("Cache-Control")]).toEqual([
      200,
      "text/html; charset=utf-8",
      "no-store",
    ]);
    expect(page.replace(/<(?:script|link)[^>]*https:[^>]*>(?:<\/script>)?/g, "")).toBe(
      [
        "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>",
        "<meta name='viewport' content='width=device-width, initial-scale=1.0'>",
        "<title>Provide Terminal</title>",
        "<link rel='stylesheet' href='/assets/assets/main-1.css'>",
        "</head><body><div id='app-root'></div>",
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>",
        "<script type='application/json' id='app-bootstrap'>",
        '{"page_kind":"dashboard","title":"Provide Terminal","app_path":"/app","assets_path":"/assets"}</script>',
        "<script type='module' src='/assets/assets/main-1.js'></script>",
        "</body></html>",
      ].join(""),
    );
    const elsewhere = page.match(/<(?:script|link)[^>]*https:[^>]*>/g) as string[];
    expect(elsewhere).toHaveLength(4);
    const policy = response.headers.get("Content-Security-Policy") as string;
    for (const tag of elsewhere) {
      const { host } = new URL(/https:[^']*/.exec(tag)?.[0] as string);
      expect(policy).toContain(host);
      // The font's styles differ from one browser to the next.
      expect(tag.includes("integrity='sha384-") && tag.includes("crossorigin='anonymous'")).toBe(
        host !== "fonts.googleapis.com",
      );
    }
    // Nothing that the policy would have the browser leave out.
    expect(page).not.toMatch(/<script>|\son\w+=/);
  });

  it("is not ended by what it is told", () => {
    const about = { session_id: "</script><!--<script>" };
    const [, told] = /id='app-bootstrap'>([^<]*)<\/script>/.exec(pageHtml({ script: "x.js", styles: [] }, about)) ?? [];
    expect(JSON.parse(told as string)).toEqual(about);
  });

  it("does without styles that the build has none of", async () => {
    const site = new Site(new FakeAssets({ "src/main.tsx": { file: "assets/main-1.js" } }));
    expect(await (await site.ask("/", await as("viewer"))).text()).not.toContain("href='/assets/");
  });

  it.each([
    ["no file of it", undefined],
    ["nothing", {}],
    ["no page's script", { "src/main.tsx": {} }],
  ])("is not there while the build has %s", async (_name, manifest) => {
    const assets = new FakeAssets(manifest ?? {});
    if (manifest === undefined) {
      assets.files.delete(MANIFEST_PATH);
    }
    expect(await new Site(assets).told("/", await as("viewer"))).toEqual([503, { error: "frontend_unavailable" }]);
    expect(await new Edge().told("/", await as("viewer"))).toEqual([503, { error: "frontend_unavailable" }]);
  });

  it("is only read", async () => {
    const site = new Site();
    expect(await site.told("/app", { method: "POST", ...(await as("admin")) })).toEqual([
      405,
      { error: "method not allowed" },
    ]);
    expect((await site.ask("/app", { method: "HEAD", ...(await as("viewer")) })).status).toBe(200);
  });
});

describe("the guest of a session", () => {
  const tunnel = {
    visibility: "private",
    share_page: "inspect",
    share_token_hash: hashToken("guest"),
    control_token_hash: hashToken("driver"),
  };

  it("sees its pages the way the link lets them", async () => {
    const site = new Site();
    site.register(tunnel);
    expect(await site.started("/app/operator/s1", cookie("guest"))).toMatchObject({
      page_kind: "operator",
      surface: "user",
      share_role: "viewer",
    });
    expect(await site.started("/app/session/s1", cookie("driver"))).toMatchObject({
      page_kind: "session",
      surface: "operator",
      share_role: "operator",
    });
    for (const [path, shown] of [
      ["/app/session/s1", cookie("made-up")],
      ["/app/session/s2", cookie("guest", "s2")],
      ["/app/session/s2", cookie("guest")],
      ["/", cookie("guest")],
    ] as const) {
      expect((await site.ask(path, shown)).status).toBe(401);
    }
    // A page that is about no session has no guests, whatever a session is called.
    site.kv.entries.set("session:undefined", JSON.stringify(tunnel));
    expect((await site.ask("/app/session/undefined", cookie("guest", "undefined"))).status).toBe(200);
    expect((await site.ask("/", cookie("guest", "undefined"))).status).toBe(401);
  });

  it("comes back by the link to the page they were let in to", async () => {
    const site = new Site();
    site.register(tunnel);
    for (const [token, page] of [
      ["guest", "inspect"],
      ["driver", "operator"],
    ] as const) {
      const response = await site.ask("/s/s1", cookie(token));
      expect([response.status, response.headers.get("Location"), response.headers.get("Set-Cookie")]).toEqual([
        302,
        `/app/${page}/s1`,
        null,
      ]);
    }
    site.register({ ...tunnel, share_page: undefined });
    expect((await site.ask("/s/s1", cookie("guest"))).headers.get("Location")).toBe("/app/session/s1");
    expect(site.asked).toEqual([]);
  });

  it("is nobody any more once the tokens ended, or from elsewhere than they are for", async () => {
    const past = new Site();
    past.register({ ...tunnel, expires_at: 1 });
    const revoked = new Site();
    revoked.register({ ...tunnel, revoked: true, share_token_hash: null, control_token_hash: null });
    const bound = new Site(undefined, { TUNNEL_IP_BINDING: "true" });
    bound.register({ ...tunnel, issued_ip: "192.0.2.1" });
    for (const site of [past, revoked, bound]) {
      expect((await site.ask("/app/session/s1", cookie("guest"))).status).toBe(401);
      expect(await site.told("/s/s1", cookie("guest"))).toEqual([404, { error: "not_found", session_id: "s1" }]);
    }
  });
});

describe("a link with an invitation", () => {
  const LINK = "/s/s1?invite=invited";
  const tunnel = {
    share_invite_hash: hashToken("invited"),
    control_invite_hash: hashToken("asked to drive"),
    share_token_hash: hashToken("guest"),
  };

  it("is exchanged by the session's object, and leaves nothing in the address", async () => {
    const site = new Site();
    site.register(tunnel);
    site.answer = async () => Response.json({ page: "inspect", role: "viewer", token: "guest" });
    const response = await site.ask(LINK);
    expect([response.status, await response.text()]).toEqual([302, ""]);
    expect(response.headers.get("Location")).toBe("/app/inspect/s1");
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expect(response.headers.get("Set-Cookie")).toBe("uterm_tunnel_s1=guest; Path=/; HttpOnly; SameSite=Lax; Secure");
    const [{ name, request }] = site.asked as [{ name: string; request: Request }];
    const { pathname, search } = new URL(request.url);
    expect([name, pathname.split("/").at(-1), search, await request.json()]).toEqual([
      "s1",
      "redeem",
      "",
      { invite: "invited" },
    ]);
    expect((await site.ask("/s/s1?invite=asked+to+drive")).status).toBe(302);
  });

  it("has its cookie go over plain HTTP where that is what is served", async () => {
    const site = new Site();
    site.register(tunnel);
    site.answer = async () => Response.json({ page: "session", role: "viewer", token: "guest" });
    const response = await handleRequest(new Request(`${ORIGIN.replace("https", "http")}${LINK}`), site.env);
    expect(response.headers.get("Set-Cookie")).toBe("uterm_tunnel_s1=guest; Path=/; HttpOnly; SameSite=Lax");
  });

  it("wakes nobody when it was made up", async () => {
    const site = new Site();
    expect(await site.told(LINK)).toEqual([404, { error: "not_found", session_id: "s1" }]);
    site.register(tunnel);
    for (const path of ["/s/s1", "/s/s1?invite=", "/s/s1?invite=made-up", "/s/s2?invite=invited"]) {
      expect(await site.told(path)).toEqual([404, { error: "not_found", session_id: path.slice(3, 5) }]);
    }
    site.register({});
    expect((await site.ask(LINK)).status).toBe(404);
    expect(site.asked).toEqual([]);
  });

  it("is not used up by who only looks whether it is there", async () => {
    const site = new Site();
    site.register(tunnel);
    expect((await site.ask(LINK, { method: "HEAD" })).status).toBe(404);
    expect((await site.ask(LINK, { method: "POST" })).status).toBe(405);
    expect(site.asked).toEqual([]);
  });

  it("does not turn away who used it before", async () => {
    const site = new Site();
    site.register(tunnel);
    site.answer = async () => Response.json({ error: "not_found" }, { status: 404 });
    expect((await site.ask(LINK)).status).toBe(404);
    const again = await site.ask(LINK, cookie("guest"));
    expect([again.status, again.headers.get("Location")]).toEqual([302, "/app/session/s1"]);
  });

  it("is to be tried again while nobody can say", async () => {
    const site = new Site();
    site.kv.entries.set("session:s1", "[]");
    expect(await site.told(LINK)).toEqual([503, { error: "registry_unavailable" }]);
    const nowhere = new Site(undefined, { SESSION_REGISTRY: undefined });
    expect((await nowhere.ask(LINK)).status).toBe(404);
    const objectless = new Site(undefined, { SESSION_RUNTIME: undefined });
    objectless.register(tunnel);
    expect((await objectless.ask(LINK)).status).toBe(404);
  });
});
