//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import { ADMIN, ask, bearer, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { HEADER_AUTH } from "../testing/sharing.ts";
import { asPerson, TENANTS } from "../testing/tenants.ts";
import type { BootstrappedServer } from "./bootstrap.ts";

const PATH = "/api/pam-events";
const LOGIN = { event: "open", username: "ada", tty: "/dev/pts/3", pid: 7, mode: "capture" };
const ID = "pam-ada-3";

const tell = (server: BootstrappedServer, body: unknown, headers?: Record<string, string>) =>
  ask(server, "POST", PATH, body, headers);

describe("a login of another server", () => {
  it("is a session to look at, until it is closed", async () => {
    const server = serve([]);
    expect(await tell(server, LOGIN, OPERATOR)).toEqual({
      status: 200,
      body: { ok: true, session_id: ID, action: "created" },
    });
    expect(server.registry.definition(ID)).toMatchObject({
      display_name: "ada (/dev/pts/3)",
      connector_type: "shell",
      connector_config: {},
      input_mode: "open",
      auto_start: false,
      ephemeral: false,
      tags: ["pam", "capture", "ada"],
      recording_enabled: false,
      owner: "ada",
      visibility: "operator",
    });
    expect((await tell(server, { ...LOGIN, event: "close" })).body).toEqual({
      ok: true,
      session_id: ID,
      action: "deleted",
    });
    expect(server.registry.definition(ID)).toBeUndefined();
    // As well as once.
    expect((await tell(server, { ...LOGIN, event: "close" })).status).toBe(200);
  });

  it("may be told of without a terminal and a mode, and in whatever a text can be made of", async () => {
    const server = serve([]);
    expect((await tell(server, { event: "open", username: 7 })).body.session_id).toBe("pam-7-tty");
    expect(server.registry.definition("pam-7-tty")).toMatchObject({
      display_name: "7 (pam)",
      tags: ["pam", "notify", "7"],
      owner: "7",
    });
  });

  it("may be told of twice", async () => {
    const server = serve([]);
    await tell(server, LOGIN);
    const again = { status: 200, body: { ok: true, session_id: ID, action: "created" } };
    expect(await tell(server, LOGIN)).toEqual(again);
  });

  it("is refused where no session can be", async () => {
    const server = serve([]);
    expect(await tell(server, { ...LOGIN, username: "a b" })).toEqual({
      status: 422,
      body: { detail: expect.stringContaining("session_id") },
    });
  });

  it.each(TENANTS.logins)("$event by $by is $status, and it is there: $there", async ({ by, event, status, there }) => {
    const server = serve([], HEADER_AUTH);
    await tell(server, LOGIN, asPerson("alice of acme"));
    expect(server.registry.definition(ID)?.tenant_id).toBe("acme");
    expect((await tell(server, { ...LOGIN, event }, asPerson(by))).status).toBe(status);
    expect(server.registry.definition(ID) !== undefined).toBe(there);
  });

  it("replays every row", () => expect(TENANTS.logins).toHaveLength(16));
});

describe("what is no such event", () => {
  it.each<[unknown, number, unknown]>([
    ["{", 400, { error: "invalid_json" }],
    ["[]", 400, { error: "invalid_json" }],
    ["null", 400, { error: "invalid_json" }],
    ["7", 400, { error: "invalid_json" }],
    [{}, 422, { error: "unknown_event", event: "" }],
    [{ event: "open " }, 422, { error: "unknown_event", event: "open " }],
    [{ event: "open", username: "" }, 422, { error: "missing_username" }],
    [{ event: "close", username: null }, 422, { error: "missing_username" }],
  ])("is answered as the reference does: %j", async (body, status, error) => {
    expect(await tell(serve([]), body)).toEqual({ status, body: error });
  });

  it("may name no tenant, which is the caller's", async () => {
    const server = serve([]);
    const answer = await tell(server, { ...LOGIN, tenant_id: "acme" }, ADMIN);
    const said = await ask(server, "POST", "/api/sessions", { session_id: "x", tenant_id: "acme" }, ADMIN);
    expect(answer).toEqual(said);
    expect(answer.status).toBe(422);
  });

  it("comes from nobody but operators and admins, of whom nothing is read before", async () => {
    const server = serve([]);
    expect(await tell(server, "{", VIEWER)).toEqual({ status: 403, body: { detail: "insufficient role privileges" } });
    vi.spyOn(server.hub.authorization, "canCreateSession").mockResolvedValue(false);
    expect(await tell(server, "{", OPERATOR)).toEqual({ status: 403, body: { detail: "insufficient privileges" } });
    expect((await tell(server, LOGIN, bearer("eve", []))).status).toBe(403);
  });
});
