//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who gets which page, what it sets, and the files anybody may have. */

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, onTestFinished, vi } from "vitest";
import { type HeaderAuthSettings, principalFromHeaders, type ServerPrincipal } from "../serverauth/index.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { serveGateways, testGateway } from "../testing/gateway.ts";
import { loadGolden } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, bearer, serve, VIEWER } from "../testing/served.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { cookiesOf } from "./cookies.ts";
import type { AppServices, RouteCall } from "./feature.ts";
import type { PageKind } from "./page-html.ts";
import { cookieValue, pageCookies } from "./page-routes.ts";

vi.mock("../telemetry/index.ts", { spy: true });

const { cookies: COOKIES } = loadGolden<{
  cookies: {
    kind: PageKind;
    name: string;
    mode: string;
    headers: Record<string, string>;
    share: string | null;
    secure: boolean;
    same_site: string;
    set: string[];
  }[];
}>("pages_golden.json");

const { principal_cookie: NAMES } = loadGolden<{
  principal_cookie: { subject: string; set: string; read: string }[];
}>("serverlogins_golden.json");

const PAGES = ["", "connect", "session/s1", "operator/s1", "replay/s1", "inspect/s1"];

let frontendDir: string;

beforeAll(() => {
  frontendDir = mkdtempSync(join(tmpdir(), "uterm-pages-"));
  mkdirSync(join(frontendDir, "assets"));
  writeFileSync(join(frontendDir, "vite-manifest.json"), '{"src/main.tsx": {"file": "assets/main-1.js"}}');
  writeFileSync(join(frontendDir, "assets", "main-1.js"), "run()");
});

afterAll(() => rmSync(frontendDir, { recursive: true, force: true }));

function build(document: Record<string, unknown> = {}, dir: string | undefined = frontendDir): BootstrappedServer {
  const sessions = [
    { session_id: "s1", display_name: "Lab <1>" },
    { session_id: "p1", visibility: "private", owner: "otto" },
  ];
  return serve(sessions, document, { frontendDir: dir });
}

const get = ({ app }: BootstrappedServer, path: string, headers: Record<string, string> = {}, method = "GET") =>
  app.handle(new Request(`http://127.0.0.1${path}`, { method, headers }));

/** What a page was told. */
const told = async (page: Response) =>
  JSON.parse(/id='app-bootstrap'>(.*?)<\/script>/.exec(await page.text())?.[1] as string);

describe("the pages", () => {
  it("are for somebody the server knows", async () => {
    const server = build();
    for (const page of PAGES) {
      expect((await get(server, `/app/${page}`)).status, page).toBe(401);
      const answer = await get(server, `/app/${page}`, VIEWER);
      expect([answer.status, answer.headers.get("content-type")], page).toEqual([200, "text/html; charset=utf-8"]);
      expect(await answer.text()).toContain("<script type='module' src='/_terminal/assets/main-1.js'></script>");
    }
  });

  it("only registers the SSH keys page when a gateway is configured", async () => {
    const disabled = build();
    expect((await get(disabled, "/app/ssh-keys", ADMIN)).status).toBe(404);
    const server = serveGateways([testGateway()]);
    const pages = server.app.routes.filter(({ method, template }) => method === "GET" && template === "/app/ssh-keys");
    expect(pages).toHaveLength(1);
  });

  it("know what they show", async () => {
    const server = build({ server: { title: "Here" } });
    expect(await told(await get(server, "/app/", VIEWER))).toEqual({
      page_kind: "dashboard",
      title: "Here",
      app_path: "/app",
      assets_path: "/_terminal",
    });
    expect(await told(await get(server, "/app/session/s1", VIEWER))).toMatchObject({
      page_kind: "session",
      title: "Lab <1>",
      session_id: "s1",
      surface: "user",
      share_role: null,
    });
  });

  it("of a session are for who may read it", async () => {
    const server = build();
    for (const [path, status, detail] of [
      ["/app/session/p1", 403, "insufficient privileges"],
      ["/app/inspect/none", 404, "unknown session: none"],
      ["/app/replay/a%20b", 422, "invalid route path parameters"],
    ] as const) {
      const answer = await get(server, path, VIEWER);
      expect([answer.status, await answer.json()]).toEqual([status, { detail }]);
    }
    expect((await get(server, "/app/session/p1", ADMIN)).status).toBe(200);
  });

  it("are where the configuration has them", async () => {
    const root = build({ ui: { app_path: "/", assets_path: "/static/files" } });
    expect((await get(root, "/", VIEWER)).status).toBe(200);
    expect((await told(await get(root, "/session/s1", VIEWER))).app_path).toBe("");
    expect((await get(root, "/static/files/assets/main-1.js")).status).toBe(200);
    expect((await get(root, "/app/", VIEWER)).status).toBe(404);
    // Braces in a path are braces.
    const odd = build({ ui: { app_path: "/{x}" } });
    expect((await get(odd, "/{x}/connect", VIEWER)).status).toBe(200);
    expect((await get(odd, "/y/connect", VIEWER)).status).toBe(404);
  });

  it("answer nothing but GET", async () => {
    const answer = await get(build(), "/app/connect", ADMIN, "POST");
    expect([answer.status, answer.headers.get("allow")]).toEqual([405, "GET"]);
  });

  it("carry the headers of every answer, and no page of a server that has no files loads one", async () => {
    const strict = build({ security: { mode: "strict" } });
    const page = await get(strict, "/app/", VIEWER);
    expect(page.headers.get("content-security-policy")).toContain("script-src 'self'");
    expect(page.headers.get("x-frame-options")).toBe("DENY");

    const bare = serve([{ session_id: "s1" }]);
    expect(await (await get(bare, "/app/session/s1", VIEWER)).text()).toContain("<uterm-session id='app-root'>");
    expect((await get(bare, "/_terminal/assets/main-1.js")).status).toBe(404);
    expect((await get(bare, "/_terminal/assets/main-1.js", {}, "POST")).status).toBe(404);
  });

  it("say in the log which list of the build cannot be read", async () => {
    const broken = mkdtempSync(join(tmpdir(), "uterm-pages-broken-"));
    onTestFinished(() => rmSync(broken, { recursive: true }));
    writeFileSync(join(broken, "vite-manifest.json"), "{");
    const { logger, events } = recording();
    serve([], {}, { frontendDir: broken, logger });
    expect(events("frontend_manifest_unreadable")).toMatchObject([{ path: join(broken, "vite-manifest.json") }]);
    // A server that was given no log has the program's, by the name of this part.
    const own = recording();
    vi.mocked(getLogger).mockImplementation((name) => (name === "provide.uterm.server.ui" ? own : recording()).logger);
    onTestFinished(() => void vi.mocked(getLogger).mockRestore());
    serve([], {}, { frontendDir: broken });
    expect(own.events("frontend_manifest_unreadable")).toHaveLength(1);
  });

  it("keep the token that was presented, where a script cannot read it", async () => {
    const [, , token, more] = (await get(build(), "/app/", VIEWER)).headers.getSetCookie();
    expect(token).toBe(`uterm_token=${VIEWER.Authorization?.slice(7)}; HttpOnly; Path=/; SameSite=lax`);
    expect(more).toBeUndefined();
    const again = await get(build(), "/app/", { cookie: (token as string).split(";")[0] as string });
    expect(again.status).toBe(200);
  });
});

describe("the files of the frontend", () => {
  it("are anybody's", async () => {
    const server = build();
    const answer = await get(server, "/_terminal/assets/main-1.js");
    expect([answer.status, await answer.text()]).toEqual([200, "run()"]);
    const head = await get(server, "/_terminal/assets/main-1.js", {}, "HEAD");
    expect([head.status, head.headers.get("content-length")]).toEqual([200, "5"]);
    const none = await get(server, "/_terminal/assets/none.js");
    expect([none.status, await none.json()]).toEqual([404, { detail: "Not Found" }]);
    const post = await get(server, "/_terminal/assets/main-1.js", {}, "POST");
    expect([post.status, post.headers.get("allow")]).toEqual([405, "GET, HEAD"]);
  });
});

describe("the cookies of a page", () => {
  it.each(COOKIES)("are the reference's: $kind for $name, $headers, $share", (row) => {
    const config = {
      auth: {
        mode: row.mode,
        principal_cookie: "uterm_principal",
        surface_cookie: "uterm_surface",
        token_cookie: "uterm_token",
      },
      tunnel: { cookie_secure: row.secure, cookie_samesite: row.same_site },
    };
    const headers = new Headers(row.headers);
    const call = {
      request: { headers },
      principal: { subject_id: row.name } as ServerPrincipal,
      share: row.share === null ? undefined : { role: "viewer", token: row.share },
    } as unknown as RouteCall;
    const sessionId = row.kind === "dashboard" ? undefined : "s-1";
    expect(pageCookies({ config } as unknown as AppServices, call, row.kind, sessionId)).toEqual(row.set);
  });

  it.each(NAMES)("carry the name $subject, and give it back", async ({ subject, set, read }) => {
    const answer = await get(build(), "/app/", bearer(subject, ["admin"]));
    expect(answer.status).toBe(200);
    const [cookie] = (answer.headers.getSetCookie()[0] as string).split("; HttpOnly");
    expect(cookie).toBe(`uterm_principal=${set}`);
    const cookies = Object.fromEntries(cookiesOf(new Headers({ cookie: cookie as string })));
    const settings = SERVER_CONFIG_DEFAULTS.auth as unknown as HeaderAuthSettings;
    expect(principalFromHeaders(new Headers(), cookies, settings).subject_id).toBe(read);
  });

  it("cannot say more than one value, whoever it is", () => {
    // The reference fails here: neither is Latin-1, or may be in a cookie.
    expect(cookieValue("\u20ac")).toBe('"\\342\\202\\254"');
    expect(["\u00e9", "\u00ff", "\u0100"].map(cookieValue)).toEqual(['"\\351"', '"\\377"', '"\\304\\200"']);
    expect(cookieValue("a\r\nSet-Cookie: x=1;\u007f")).toBe('"a\\015\\012Set-Cookie: x=1\\073\\177"');
  });
});
