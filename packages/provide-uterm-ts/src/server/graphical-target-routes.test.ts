//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which consoles there are, for whom, and what may be changed about them. */

import { describe, expect, it, vi } from "vitest";
import { InMemoryGraphicalTargetRegistry, scopeForTenant } from "../graphical/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { ask, bearer, NOW, serve } from "../testing/served.ts";
import { built } from "../testing/sharing.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { graphicalTargetsOf } from "./graphical-target-routes.ts";

type Document = Record<string, unknown>;

const { updates: UPDATES } = loadGolden<{
  updates: {
    target: Document;
    cases: { created: Document; body: Document; status: number; detail: Document | null; stored: Document }[];
  };
}>("graphicaltargets_golden.json");

const PATH = "/api/graphical-targets";
const ACME = bearer("olga", ["operator"], "acme");
const GLOBEX = bearer("gus", ["operator"], "globex");
const WHEN = new Date(NOW * 1000).toISOString().replace(".000Z", "+00:00");

const SEED = {
  target_id: "seed",
  tenant_id: "acme",
  name: "Lab",
  target_address: "rfbs://lab:5900",
  protocol: "rfb",
};

const refused = (status: number, code: string, message: string) => ({ status, body: { detail: { code, message } } });
const NOT_FOUND = refused(404, "graphical_target_not_found", "graphical target not found");
const invalid = (message: string) => refused(422, "graphical_target_invalid", message);

async function created(server: BootstrappedServer, body: Document, who = ACME): Promise<Document> {
  const answer = await ask(server, "POST", PATH, body, who);
  expect(answer.status).toBe(201);
  return answer.body;
}

describe("graphical targets", () => {
  it("are the caller's tenant's, the configured ones among them", async () => {
    const server = serve([], { graphical_targets: [SEED, { ...SEED, target_id: "off", enabled: false }] });
    expect(await ask(server, "GET", PATH, undefined, ACME)).toEqual({
      status: 200,
      body: {
        items: [
          {
            target_id: "seed",
            tenant_id: "acme",
            display_name: "Lab",
            protocol: "rfb",
            endpoint: "lab:5900",
            width: 640,
            height: 480,
            is_system: true,
            is_static: true,
            created_at: expect.any(String),
            config: { tls: true },
          },
        ],
        limit: 100,
        offset: 0,
        total: 1,
      },
    });
    expect((await ask(server, "GET", PATH, undefined, GLOBEX)).body.items).toEqual([]);
    expect(await ask(server, "GET", `${PATH}/seed`, undefined, GLOBEX)).toEqual(NOT_FOUND);
    expect((await ask(server, "GET", `${PATH}/seed`, undefined, ACME)).body.target_id).toBe("seed");
  });

  it("are shown by the page", async () => {
    const server = serve([]);
    const ids: unknown[] = [];
    for (let count = 0; count < 3; count += 1) {
      ids.push((await created(server, { protocol: "memory" })).target_id);
    }
    ids.sort();
    const page = async (query: string) => (await ask(server, "GET", `${PATH}?${query}`, undefined, ACME)).body;
    const shown = (answer: { items: Document[] }) => answer.items.map((one) => one.target_id);
    const second = await page("limit=1&offset=%201%20");
    expect([shown(second), second.limit, second.offset, second.total]).toEqual([[ids[1]], 1, 1, 3]);
    expect(shown(await page("limit=&offset=9"))).toEqual([]);
    expect(shown(await page("limit=9&limit=2"))).toEqual(ids.slice(0, 2));
    expect(shown(await page("limit=200"))).toEqual(ids);
  });

  it.each([
    ["limit=0", "limit must be between 1 and 200"],
    ["limit=201", "limit must be between 1 and 200"],
    ["limit=1.5", "limit must be between 1 and 200"],
    ["offset=-1", "offset must be non-negative"],
    ["offset=x", "offset must be non-negative"],
  ])("have no page %s", async (query, message) => {
    expect(await ask(serve([]), "GET", `${PATH}?${query}`, undefined, ACME)).toEqual(invalid(message));
  });

  it.each([
    ["nobody without a tenant", bearer("root", ["admin"]), "GET"],
    ["nobody who may only look at them, to change one", bearer("vera", ["viewer"], "acme"), "POST"],
  ])("are for %s", async (_who, headers, method) => {
    const answer = await ask(serve([]), method, PATH, method === "GET" ? undefined : {}, headers);
    expect(answer).toEqual({ status: 403, body: { detail: "graphical target access denied" } });
  });
});

describe("a new target", () => {
  it("is what was asked for, without its secrets", async () => {
    const server = serve([]);
    const secret = "hunter2"; // pragma: allowlist secret
    const target = await created(server, {
      display_name: "Lab",
      endpoint: "rfb://lab:5900",
      secret,
      ca_secret_ref: "env:CA", // pragma: allowlist secret
      client_cert_secret_ref: "file:/cert", // pragma: allowlist secret
      client_key_secret_ref: "file:/key", // pragma: allowlist secret
      width: "800",
      height: 600,
      is_system: true,
      is_static: true,
      config: { tls: true },
    });
    expect(target).toEqual({
      target_id: expect.stringMatching(/^gt-[0-9a-f]{12}$/),
      tenant_id: "acme",
      display_name: "Lab",
      protocol: "rfb",
      endpoint: "lab:5900",
      width: 800,
      height: 600,
      is_system: false,
      is_static: false,
      created_at: WHEN,
      created_by: "olga",
      config: { tls: true },
    });
    expect((await ask(server, "GET", `${PATH}/${target.target_id}`, undefined, ACME)).body).toEqual(target);
  });

  it.each([[["x"]], ["x"], [7], [null], [{}]])("has no configuration of its protocol in %j", async (config) => {
    expect((await created(serve([]), { display_name: "a", protocol: "memory", config })).config).toBeUndefined();
  });

  it("has what nobody says", async () => {
    const said = { display_name: " ", protocol: "memory", width: null, endpoint: null, config: [] };
    expect(await created(serve([]), said)).toMatchObject({ display_name: "graphical-target", width: 640, height: 480 });
  });

  it.each<[unknown, ReturnType<typeof refused>]>([
    ["{", invalid("invalid request body")],
    [[], invalid("invalid request body")],
    ["null", invalid("invalid request body")],
    [{ hostname: "x" }, invalid("invalid request body")],
    [{ display_name: 7 }, invalid("display_name must be a string")],
    [{ width: true }, invalid("width must be an integer")],
    [{ width: 1.5 }, invalid("width must be an integer")],
    [{ height: "tall" }, invalid("height must be an integer")],
    [{ tenant_id: "globex" }, refused(422, "tenant_managed", "tenant_id is assigned from authenticated identity")],
    [{ target_id: null }, invalid("target_id is server-assigned and cannot be supplied")],
    [{}, invalid("graphical target definition is invalid")],
    [{ protocol: "memory", width: 9000 }, invalid("graphical target definition is invalid")],
  ])("is refused: %j", async (body, answer) => {
    const server = serve([]);
    expect(await ask(server, "POST", PATH, body, ACME)).toEqual(answer);
    expect((await ask(server, "GET", PATH, undefined, ACME)).body.total).toBe(0);
  });
});

describe("a change to a target", () => {
  it("replaces all of it but who made it and when", async () => {
    let time = NOW;
    const server = serve([], {}, { now: () => time });
    const before = await created(server, { display_name: "Lab", protocol: "memory", width: 800 });
    time += 1.5;
    const path = `${PATH}/${before.target_id}`;
    const change = { target_id: before.target_id, endpoint: "lab:5900" };
    const { status, body } = await ask(server, "PUT", path, change, bearer("otto", ["operator"], "acme"));
    expect(status).toBe(200);
    expect(body).toEqual({
      ...before,
      protocol: "rfb",
      endpoint: "lab:5900",
      width: 640,
      updated_by: "otto",
      updated_at: new Date(time * 1000).toISOString().replace("Z", "000+00:00"),
    });
    const named = await ask(server, "PUT", path, { display_name: "Den", protocol: "memory" }, ACME);
    expect(named.body.display_name).toBe("Den");
  });

  it.each(UPDATES.cases)("forgets no secret in silence: $created, then $body", async (row) => {
    const { server, app } = built(() => serve([]));
    const { target_id: id } = await created(server, { ...UPDATES.target, ...row.created });
    const { status, body } = await ask(server, "PUT", `${PATH}/${id}`, { ...UPDATES.target, ...row.body }, ACME);
    expect([status, body.detail ?? null]).toEqual([row.status, row.detail]);
    const scope = must(scopeForTenant("acme"), "a scope");
    const kept = must(graphicalTargetsOf(app).get(scope, id as string), "the target");
    expect({
      secret: kept.secret,
      ca_secret_ref: kept.caSecretRef,
      client_cert_secret_ref: kept.clientCertSecretRef,
      client_key_secret_ref: kept.clientKeySecretRef,
    }).toEqual(row.stored);
  });

  it("is refused where there is none to change", async () => {
    const server = serve([], { graphical_targets: [SEED] });
    const { target_id: own } = await created(server, { protocol: "memory" });
    const { target_id: theirs } = await created(server, { protocol: "memory" }, GLOBEX);
    const immutable = refused(409, "graphical_target_immutable", "static graphical target is immutable");
    const memory = { protocol: "memory" };
    for (const [method, id, body, answer] of [
      ["PUT", "seed", memory, immutable],
      ["DELETE", "seed", undefined, immutable],
      ["PUT", theirs, memory, NOT_FOUND],
      ["DELETE", theirs, undefined, NOT_FOUND],
      ["PUT", "none", memory, NOT_FOUND],
      ["DELETE", "none", undefined, NOT_FOUND],
      ["PUT", own, { target_id: "b" }, refused(409, "target_id_mismatch", "target_id must match the request path")],
      ["PUT", own, { height: 0 }, invalid("graphical target definition is invalid")],
    ] as const) {
      expect(await ask(server, method, `${PATH}/${id}`, body, ACME), `${method} ${id}`).toEqual(answer);
    }
    expect((await ask(server, "GET", PATH, undefined, GLOBEX)).body.total).toBe(1);
  });

  it("may be its end", async () => {
    const server = serve([]);
    const { target_id: id } = await created(server, { protocol: "memory" });
    expect((await ask(server, "DELETE", `${PATH}/${id}`, undefined, ACME)).status).toBe(204);
    expect(await ask(server, "GET", `${PATH}/${id}`, undefined, ACME)).toEqual(NOT_FOUND);
  });
});

describe("a registry that fails", () => {
  it("is not told to the caller as something they did", async () => {
    const list = vi.spyOn(InMemoryGraphicalTargetRegistry.prototype, "list").mockImplementation(() => {
      throw new Error("out of order");
    });
    await expect(ask(serve([]), "GET", PATH, undefined, ACME)).rejects.toThrow("out of order");
    list.mockRestore();
  });
});

describe("a configured target that is none", () => {
  it("stops the server", () => {
    expect(() => serve([], { graphical_targets: [{ ...SEED, target_address: "" }] })).toThrow(
      "graphical target requires target_address for rfb protocol: seed",
    );
  });
});
