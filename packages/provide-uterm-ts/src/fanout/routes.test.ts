//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The fan-out REST surface, minus group creation, which is held on its own in
 * `routes-create.test.ts`.
 */

import { describe, expect, it } from "vitest";
import {
  FakeController,
  golden,
  harness,
  OTHER,
  PERSON,
  PRINCIPAL,
  request,
} from "../testing/fanout-routes-harness.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { createFanoutRoutes, FANOUT_ROUTE_PATHS, type FanoutRoutesController, fanOutGroup } from "./index.ts";

describe("the route table", () => {
  it("matches the reference", () => {
    // The paths are the contract every client is written against.
    expect([...FANOUT_ROUTE_PATHS].sort()).toStrictEqual(golden.routes);
  });
});

describe("the global-admin boundary", () => {
  it("fails closed when the admin authorizer is unavailable", async () => {
    const routes = createFanoutRoutes({
      controller: new FakeController(),
      registry: { getDefinition: async () => undefined },
      authz: {
        canKnowOf: async () => true,
        isAdmin: async () => {
          throw new Error("authorizer unavailable");
        },
        canReadSession: async () => true,
      },
    });

    const response = await routes.listGroups(request(PRINCIPAL));

    expect(response).toMatchObject({ status: 403, body: { error: "global admin role required" } });
  });

  it("rejects every route before parsing or group lookup", async () => {
    const controller = new FakeController();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "fleet", workerIds: [], createdBy: PERSON, createdAt: 1 }),
    );
    const routes = createFanoutRoutes({
      controller,
      registry: { getDefinition: async () => undefined },
      authz: {
        canKnowOf: async () => true,
        isAdmin: async () => false,
        canReadSession: async () => true,
      },
    });
    const viewer = {
      subjectId: PRINCIPAL,
      subject_id: PRINCIPAL,
      tenant_id: "acme",
      roles: new Set(["viewer"]),
      scopes: new Set<string>(),
      claims: {},
    };
    const request = { principal: viewer, body: { data: "id", grantee: OTHER } };

    const responses = [
      await routes.createGroup(request),
      await routes.listGroups(request),
      await routes.deleteGroup(request, "g1"),
      await routes.sendToGroup(request, "g1"),
      await routes.grantAccess(request, "g1"),
    ];

    expect(responses.map((response) => response.status)).toStrictEqual([403, 403, 403, 403, 403]);
    expect(controller.calls).toStrictEqual([]);
  });

  it.each([
    [undefined, 401],
    [{ subject_id: "viewer", roles: new Set(["viewer"]), scopes: new Set<string>() }, 403],
    [{ subject_id: "operator", roles: new Set(["operator"]), scopes: new Set<string>() }, 403],
    [
      {
        subject_id: "scoped-admin",
        roles: new Set(["admin"]),
        scopes: new Set<string>(),
        admin_session_scope: "w1",
      },
      403,
    ],
  ])("rejects %j before an invalid body is parsed", async (principal, expected) => {
    const controller = new FakeController();
    const routes = createFanoutRoutes({
      controller,
      registry: { getDefinition: async () => undefined },
      authz: {
        canKnowOf: async () => true,
        isAdmin: async (candidate) => candidate.roles.has("admin") && (candidate.admin_session_scope ?? null) === null,
        canReadSession: async () => true,
      },
    });

    const response = await routes.createGroup({ principal, body: ["invalid"] });

    expect(response.status).toBe(expected);
    expect(controller.calls).toStrictEqual([]);
  });
});

describe("when the feature is off", () => {
  it("answers 501 on every route", async () => {
    // A 501 rather than a 500 is the difference between "not built" and
    // "broken", and a client can act on the first.
    const { routes } = harness({ controller: undefined as unknown as FanoutRoutesController });
    const off = createFanoutRoutes({
      registry: { getDefinition: async () => undefined },
      authz: { canKnowOf: async () => true, isAdmin: async () => true, canReadSession: async () => true },
    });
    void routes;
    const responses = [
      await off.createGroup(request(PRINCIPAL, {})),
      await off.listGroups(request(PRINCIPAL)),
      await off.deleteGroup(request(PRINCIPAL), "g1"),
      await off.sendToGroup(request(PRINCIPAL, {}), "g1"),
      await off.grantAccess(request(PRINCIPAL, {}), "g1"),
    ];
    const expected = golden.disabled["GET /api/fanout/groups"];
    for (const response of responses) {
      expect(response).toStrictEqual(expected);
    }
  });
});

describe("a body that is not an object", () => {
  it("is refused on every route that reads one, and nothing is done", async () => {
    const { routes, controller } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    // What is not JSON at all reaches a route as no body.
    for (const body of [["not", "an", "object"], "a string", 42, null, undefined]) {
      expect({
        create: await routes.createGroup(request(PRINCIPAL, body)),
        send: await routes.sendToGroup(request(PRINCIPAL, body), "g1"),
        grant: await routes.grantAccess(request(PRINCIPAL, body), "g1"),
      }).toStrictEqual(golden.malformed_body);
    }
    expect(new Set(controller.calls.map(([call]) => call))).toStrictEqual(new Set(["get_group"]));
  });

  const unusable = loadGolden<{
    unusable: { name: string; path: string; body: string; status: number; detail: string | null }[];
  }>("security_requests_golden.json").unusable.filter(({ path }) => path.startsWith("/api/fanout/"));

  /** What a body is to a parser that reads the two words JSON does not have, or nothing if it is not JSON. */
  function parsed(body: string): unknown {
    try {
      return JSON.parse(body.replace(/(NaN|-Infinity)(?=\})/, '"<$1>"'), (_key, value: unknown) => {
        const word = /^<(.*)>$/.exec(String(value))?.[1];
        return word === undefined ? value : Number(word);
      });
    } catch {
      return undefined;
    }
  }

  it("is recorded this many ways", () => expect(unusable).toHaveLength(90));

  it.each(unusable)("$name", async ({ path, body, status, detail }) => {
    const { routes, controller } = harness({ readable: ["w1", "s1"] });
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    const asked = request(PRINCIPAL, parsed(body));
    const served = {
      groups: () => routes.createGroup(asked),
      send: () => routes.sendToGroup(asked, "g1"),
      grants: () => routes.grantAccess(asked, "g1"),
    };
    const response = await served[path.split("/").at(-1) as keyof typeof served]();
    expect(response.status).toBe(status);
    if (detail !== null) {
      expect(response.body).toStrictEqual({ detail });
      expect(controller.calls.map(([call]) => call).filter((call) => call !== "get_group")).toStrictEqual([]);
    }
  });

  it("does not affect the routes that take no body", async () => {
    const { routes, controller } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: [], createdBy: PERSON, createdAt: 1 }),
    );
    expect((await routes.listGroups(request(PRINCIPAL))).status).toBe(200);
    expect((await routes.deleteGroup(request(PRINCIPAL), "g1")).status).toBe(204);
  });
});

describe("listing groups", () => {
  it("returns only the summary fields", async () => {
    // The full record carries grants and thresholds, which a listing has no
    // reason to hand out.
    const { routes, controller } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "fleet", workerIds: ["w1", "w2"], createdBy: PERSON, createdAt: 1 }),
    );
    const response = await routes.listGroups(request(PRINCIPAL));
    expect(response.status).toBe(golden.list.status);
    expect(response.body).toStrictEqual([{ group_id: "g1", name: "fleet", session_count: 2, mode: "parallel" }]);
  });

  it("asks the controller for the caller's groups", async () => {
    const { routes, controller } = harness();
    await routes.listGroups(request(PRINCIPAL));
    expect(controller.calls.at(-1)).toStrictEqual(["list_groups", PERSON]);
  });

  it("is empty when there are none", async () => {
    const { routes } = harness();
    expect((await routes.listGroups(request(PRINCIPAL))).body).toStrictEqual([]);
  });
});

describe("a group that is not there", () => {
  /** Every route that takes a group id. */
  async function attempts(routes: ReturnType<typeof harness>["routes"], principal: string) {
    return {
      delete: await routes.deleteGroup(request(principal), "nope"),
      send: await routes.sendToGroup(request(principal, { data: "ls\r" }), "nope"),
      grant: await routes.grantAccess(request(principal, { grantee: OTHER }), "nope"),
    };
  }

  it("answers 404 on every route that names one", async () => {
    const { routes } = harness();
    expect(await attempts(routes, PRINCIPAL)).toStrictEqual(golden.missing);
  });

  it("answers 404 rather than 403 for a group the caller has no part in", async () => {
    // 403 would confirm the group exists, which is a probe.
    const { routes } = harness();
    expect((await attempts(routes, OTHER)).delete.status).toBe(404);
  });

  it("looks the group up as the caller, so one it may not see is simply absent", async () => {
    // This is what makes the 404 real: an access-aware controller hides the
    // group, and the route never gets far enough to answer 403. Looking it up
    // without the principal would turn every hidden group into a 403, which
    // is a yes/no oracle for whether it exists.
    const controller = new FakeController();
    const hidden = fanOutGroup({
      groupId: "g1",
      name: "",
      workerIds: [],
      createdBy: PERSON,
      createdAt: 1,
    });
    controller.groups.set("g1", hidden);
    controller.getGroup = async (groupId: string, principal: string) =>
      principal === PERSON ? controller.groups.get(groupId) : undefined;
    const { routes } = harness({ controller });
    expect(await routes.deleteGroup(request(OTHER), "g1")).toStrictEqual(golden.missing.delete);
    expect(await routes.sendToGroup(request(OTHER, { data: "ls" }), "g1")).toStrictEqual(golden.missing.send);
    expect(await routes.grantAccess(request(OTHER, { grantee: OTHER }), "g1")).toStrictEqual(golden.missing.grant);
  });
});

describe("a group the caller did not create", () => {
  /** A group created by `PRINCIPAL`. */
  function existing(controller: FakeController): string {
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "fleet", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    return "g1";
  }

  it("may not be deleted", async () => {
    const { routes, controller } = harness();
    const groupId = existing(controller);
    expect(await routes.deleteGroup(request(OTHER), groupId)).toStrictEqual(golden.not_creator.delete);
    expect(controller.groups.has(groupId)).toBe(true);
  });

  it("may not be granted away", async () => {
    // Being able to send to a group is not being able to hand it to somebody
    // else.
    const { routes, controller } = harness();
    const groupId = existing(controller);
    expect(await routes.grantAccess(request(OTHER, { grantee: OTHER }), groupId)).toStrictEqual(
      golden.not_creator.grant,
    );
    expect(controller.calls.some((call) => call[0] === "grant_access")).toBe(false);
  });

  it("may still be sent to", async () => {
    // Sending is what a grant is for; only the group's shape is the
    // creator's to change.
    const { routes, controller } = harness();
    const groupId = existing(controller);
    expect((await routes.sendToGroup(request(OTHER, { data: "ls\r" }), groupId)).status).toBe(200);
  });
});

describe("sending to a group", () => {
  /** A harness holding one group. */
  function withGroup() {
    const harnessed = harness();
    harnessed.controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1", "w2"], createdBy: PERSON, createdAt: 1 }),
    );
    return harnessed;
  }

  it("shapes the result the way the reference does", async () => {
    const { routes } = withGroup();
    const response = await routes.sendToGroup(
      request(PRINCIPAL, { data: "uptime\r", quiesce_ms: 50, max_response_ms: 900 }),
      "g1",
    );
    expect(response.status).toBe(golden.send.status);
    expect({ ...(response.body as Record<string, unknown>), group_id: "<uuid>" }).toStrictEqual({
      ...golden.send.body,
      group_id: "<uuid>",
      error: null,
      approval_required: false,
      approval_id: null,
      command: "uptime\r",
    });
  });

  it.each([
    ["deny", "blocked", false, null],
    ["hold", null, true, "approval-1"],
  ])("serializes explicit policy fields for %s", async (_kind, error, approvalRequired, approvalId) => {
    const { routes, controller } = withGroup();
    controller.sendResult = {
      groupId: "g1",
      sendId: approvalId ?? "send-1",
      command: "id",
      sentAt: 1000,
      results: [],
      divergentSessions: [],
      failedSessions: [],
      error,
      approvalRequired,
      approvalId,
    };

    const response = await routes.sendToGroup(request(PRINCIPAL, { data: "id" }), "g1");

    expect(response.status).toBe(200);
    expect(response.body).toMatchObject({
      error,
      approval_required: approvalRequired,
      approval_id: approvalId,
    });
  });

  it("passes the caller's timing overrides through", async () => {
    const { routes, controller } = withGroup();
    await routes.sendToGroup(request(PRINCIPAL, { data: "x", quiesce_ms: 50, max_response_ms: 900 }), "g1");
    expect(controller.calls.at(-1)).toStrictEqual(["send", "g1", "x", PRINCIPAL, 50, 900]);
  });

  it.each([
    [{ quiesce_ms: "50", max_response_ms: " 9_00 " }, [50, 900]],
    [{ quiesce_ms: 50.9, max_response_ms: 0 }, [50, 0]],
    [{ quiesce_ms: null, max_response_ms: null }, [null, null]],
    [{ quiesce_ms: 0, max_response_ms: 600_000 }, [0, 600_000]],
  ])("reads the timings of %j as the reference does", async (timings, read) => {
    const { routes, controller } = withGroup();
    await routes.sendToGroup(request(PRINCIPAL, { data: "x", ...timings }), "g1");
    expect(controller.calls.at(-1)?.slice(4)).toStrictEqual(read);
  });

  it.each([
    [2 ** 62, "quiesce_ms must be a whole number from 0 to 600000"],
    [-(2 ** 62), "quiesce_ms must be a whole number from 0 to 600000"],
    // No clock can count to it.
    [2 ** 63, "quiesce_ms must be a whole number"],
    [-(2 ** 63), "quiesce_ms must be a whole number"],
  ])("refuses to wait %d ms", async (wait, detail) => {
    const { routes } = withGroup();
    const response = await routes.sendToGroup(request(PRINCIPAL, { data: "x", quiesce_ms: wait }), "g1");
    expect(response).toStrictEqual({ status: 422, body: { detail } });
  });

  it("lets a failure that is not the caller's through", async () => {
    const { routes, controller } = withGroup();
    controller.send = () => Promise.reject(new Error("the store is down"));
    await expect(routes.sendToGroup(request(PRINCIPAL, { data: "x" }), "g1")).rejects.toThrow("the store is down");
  });

  it("leaves the timings unset when the caller gives none", async () => {
    // Unset means "use the group's own", which is not the same as zero.
    const { routes, controller } = withGroup();
    await routes.sendToGroup(request(PRINCIPAL, { data: "x" }), "g1");
    expect(controller.calls.at(-1)).toStrictEqual([
      "send",
      "g1",
      "x",
      PRINCIPAL,
      golden.send_defaults_call[4],
      golden.send_defaults_call[5],
    ]);
  });

  it("leaves current member authorization to the controller", async () => {
    const harnessed = harness({ readable: ["w1"] });
    harnessed.controller.groups.set(
      "g1",
      fanOutGroup({
        groupId: "g1",
        name: "private-member",
        workerIds: ["w1", "secret"],
        createdBy: PERSON,
        createdAt: 1000,
      }),
    );

    await harnessed.routes.sendToGroup(request(PRINCIPAL, { data: "id" }), "g1");

    expect(harnessed.controller.calls.at(-1)).toStrictEqual(["send", "g1", "id", PRINCIPAL, null, null]);
  });
});

describe("granting access", () => {
  /** A harness holding one group. */
  function withGroup() {
    const harnessed = harness();
    harnessed.controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    return harnessed;
  }

  it("answers with no content", async () => {
    const { routes } = withGroup();
    expect(await routes.grantAccess(request(PRINCIPAL, { grantee: OTHER }), "g1")).toStrictEqual(golden.grant);
  });

  it("passes the grantee through", async () => {
    const { routes, controller } = withGroup();
    await routes.grantAccess(request(PRINCIPAL, { grantee: OTHER }), "g1");
    expect(controller.calls.at(-1)).toStrictEqual(["grant_access", "g1", `acme/${OTHER}`, PERSON]);
  });

  it.each([{}, { grantee: "" }])("needs somebody to grant it to: %j", async (body) => {
    const { routes, controller } = withGroup();
    const refused = { status: 422, body: { detail: "grantee is required" } };
    expect(await routes.grantAccess(request(PRINCIPAL, body), "g1")).toStrictEqual(refused);
    expect(controller.calls.filter(([name]) => name === "grant_access")).toEqual([]);
  });
});

describe("deleting a group", () => {
  it("answers with no content and removes it", async () => {
    const { routes, controller } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: [], createdBy: PERSON, createdAt: 1 }),
    );
    expect(await routes.deleteGroup(request(PRINCIPAL), "g1")).toStrictEqual(golden.delete);
    expect(controller.groups.has("g1")).toBe(!golden.delete_removed_it);
  });
});

describe("the audit trail", () => {
  it("records every change, and nothing that only reads", async () => {
    // The trail is what an incident review has; a create, a send, a grant and
    // a delete all change what a fleet can be driven with.
    const { routes, controller, audited } = harness();
    const created = await routes.createGroup(request(PRINCIPAL, { worker_ids: ["w1"], name: "fleet" }));
    const groupId = (created.body as { group_id: string }).group_id;
    await routes.listGroups(request(PRINCIPAL));
    await routes.sendToGroup(request(PRINCIPAL, { data: "ls\r" }), groupId);
    await routes.grantAccess(request(PRINCIPAL, { grantee: OTHER }), groupId);
    await routes.deleteGroup(request(PRINCIPAL), groupId);
    expect(audited.map((record) => record.event)).toStrictEqual([
      "fanout.create_group",
      "fanout.send",
      "fanout.grant_access",
      "fanout.delete_group",
    ]);
    expect(audited.every((record) => record.principal === PRINCIPAL)).toBe(true);
    void controller;
  });

  it("has a row for each command to log", () => expect(golden.audit_commands).toHaveLength(6));

  it.each(golden.audit_commands)("logs $data without its secrets, and not all of it", async ({ data, command }) => {
    const { routes, controller, audited } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    await routes.sendToGroup(request(PRINCIPAL, { data }), "g1");
    expect(audited.map((record) => record.detail)).toStrictEqual([{ group_id: "g1", send_id: "send-1", command }]);
  });

  it("records nothing for a request it refused", async () => {
    const { routes, audited } = harness();
    await routes.createGroup(request(PRINCIPAL, { name: "fleet", worker_ids: ["secret"] }));
    await routes.deleteGroup(request(PRINCIPAL), "nope");
    expect(audited).toStrictEqual([]);
  });

  it("truncates the command it records", async () => {
    // The audit trail is not a transcript, and a paste of a whole script
    // would bury the events either side of it.
    const { routes, controller, audited } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    await routes.sendToGroup(request(PRINCIPAL, { data: "x".repeat(300) }), "g1");
    expect((must(audited.at(-1), "the last audit entry").detail.command as string).length).toBe(
      golden.audit_command_length,
    );
  });

  it("matches the recorded details", async () => {
    const { routes, controller, audited } = harness();
    controller.groups.set(
      "g1",
      fanOutGroup({ groupId: "g1", name: "", workerIds: ["w1"], createdBy: PERSON, createdAt: 1 }),
    );
    await routes.grantAccess(request(PRINCIPAL, { grantee: OTHER }), "g1");
    const recorded = golden.audit.find((record) => record.event === "fanout.grant_access");
    expect(audited.at(-1)?.detail).toStrictEqual({ ...recorded?.detail, group_id: "g1" });
  });

  it("works without an audit sink at all", async () => {
    // The sink is optional; a deployment without one must not fail every
    // write.
    const routes = createFanoutRoutes({
      controller: new FakeController(),
      registry: { getDefinition: async () => "one" },
      authz: { canKnowOf: async () => true, isAdmin: async () => true, canReadSession: async () => true },
    });
    const { status, body } = await routes.createGroup(request(PRINCIPAL, { name: "fleet", worker_ids: ["w1"] }));
    expect(status).toBe(200);
    // An id nobody can guess, as `uuid4().hex` is: its version and variant say so.
    expect((body as { group_id: string }).group_id).toMatch(/^[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}$/);
  });
});
