//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * End-to-end HTTP tests for strict fan-out admission on the served server app.
 *
 * Holds the TypeScript HTTP server to the `fanout.rest.strict` contract
 * (conformance scenario `010_fanout_strict_admission`): unknown members are
 * refused with `400 {"error": "unknown fan-out session: <id>"}` by default,
 * permitted only when `fanout_allow_unknown_members` is explicitly enabled,
 * and known sessions remain subject to read-access enforcement.
 */

import { describe, expect, it } from "vitest";
import { SERVER_CAPABILITIES } from "../conformance/serve.ts";
import { bootstrapServer } from "../server/bootstrap.ts";

function jsonRequest(
  path: string,
  options: { method?: string; token?: string; body?: unknown; rawBody?: string } = {},
): Request {
  const headers: Record<string, string> = {};
  if (options.token !== undefined) {
    headers.Authorization = `Bearer ${options.token}`;
  }
  const init: RequestInit = { method: options.method ?? "GET", headers };
  if (options.rawBody !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = options.rawBody;
  } else if (options.body !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(options.body);
  }
  return new Request(`http://127.0.0.1${path}`, init);
}

describe("served fan-out strict admission", () => {
  it("advertises fanout.rest.strict in SERVER_CAPABILITIES", () => {
    expect(SERVER_CAPABILITIES).toContain("fanout.rest.strict");
  });

  it("rejects unknown members by default with 400 and the bridge error envelope", async () => {
    const server = bootstrapServer({ authMode: "dev_token" });
    expect(server.config.fanout_allow_unknown_members).toBe(false);

    const response = await server.app.handle(
      jsonRequest("/api/fanout/groups", {
        method: "POST",
        token: server.token,
        body: { name: "must-not-exist", worker_ids: ["future-worker"] },
      }),
    );

    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error: "unknown fan-out session: future-worker" });

    const listed = await server.app.handle(jsonRequest("/api/fanout/groups", { token: server.token }));
    expect(listed.status).toBe(200);
    expect(await listed.json()).toEqual([]);
  });

  it("permits unknown dormant members only when fanout_allow_unknown_members is enabled", async () => {
    const server = bootstrapServer({
      authMode: "dev_token",
      document: { fanout_allow_unknown_members: true },
    });
    expect(server.config.fanout_allow_unknown_members).toBe(true);

    const created = await server.app.handle(
      jsonRequest("/api/fanout/groups", {
        method: "POST",
        token: server.token,
        body: { name: "dormant-ok", worker_ids: ["future-worker"] },
      }),
    );

    expect(created.status).toBe(200);
    const body = (await created.json()) as { group_id: string; name: string; session_count: number };
    expect(body.name).toBe("dormant-ok");
    expect(body.session_count).toBe(1);
    expect(typeof body.group_id).toBe("string");
  });

  it("supports create, list, grant, send, and delete for known readable sessions", async () => {
    const server = bootstrapServer({ authMode: "dev_token" });

    const created = await server.app.handle(
      jsonRequest("/api/fanout/groups", {
        method: "POST",
        token: server.token,
        body: { name: "known-fleet", worker_ids: ["provide-shell"] },
      }),
    );
    expect(created.status).toBe(200);
    const { group_id: groupId } = (await created.json()) as {
      group_id: string;
      name: string;
      session_count: number;
    };

    const listed = await server.app.handle(jsonRequest("/api/fanout/groups", { token: server.token }));
    expect(listed.status).toBe(200);
    expect(await listed.json()).toEqual([
      { group_id: groupId, name: "known-fleet", session_count: 1, mode: "parallel" },
    ]);

    const granted = await server.app.handle(
      jsonRequest(`/api/fanout/groups/${groupId}/grants`, {
        method: "POST",
        token: server.token,
        body: { grantee: "other-admin" },
      }),
    );
    expect(granted.status).toBe(204);
    expect(await granted.text()).toBe("");

    const sent = await server.app.handle(
      jsonRequest(`/api/fanout/groups/${groupId}/send`, {
        method: "POST",
        token: server.token,
        body: { data: "echo hi\n", quiesce_ms: 10, max_response_ms: 50 },
      }),
    );
    expect(sent.status).toBe(200);
    const sendBody = (await sent.json()) as { group_id: string; command: string; failed_sessions: string[] };
    expect(sendBody.group_id).toBe(groupId);
    expect(sendBody.command).toBe("echo hi\n");

    const deleted = await server.app.handle(
      jsonRequest(`/api/fanout/groups/${groupId}`, { method: "DELETE", token: server.token }),
    );
    expect(deleted.status).toBe(204);
    expect(await deleted.text()).toBe("");

    const afterDelete = await server.app.handle(jsonRequest("/api/fanout/groups", { token: server.token }));
    expect(await afterDelete.json()).toEqual([]);
  });

  it("enforces authentication, JSON object validation, and HTTP methods", async () => {
    const server = bootstrapServer({ authMode: "dev_token" });

    const unauth = await server.app.handle(
      jsonRequest("/api/fanout/groups", {
        method: "POST",
        body: { name: "x", worker_ids: ["future-worker"] },
      }),
    );
    expect(unauth.status).toBe(401);
    expect(await unauth.json()).toEqual({ detail: "authentication required" });

    const badJson = await server.app.handle(
      jsonRequest("/api/fanout/groups", {
        method: "POST",
        token: server.token,
        rawBody: "{not-json",
      }),
    );
    expect(badJson.status).toBe(422);
    expect(await badJson.json()).toEqual({ detail: "request body must be a JSON object" });

    const badCollectionMethod = await server.app.handle(
      jsonRequest("/api/fanout/groups", { method: "PUT", token: server.token }),
    );
    expect(badCollectionMethod.status).toBe(405);
    expect(badCollectionMethod.headers.get("Allow")).toBe("GET, POST");

    const badGroupMethod = await server.app.handle(
      jsonRequest("/api/fanout/groups/g1", { method: "GET", token: server.token }),
    );
    expect(badGroupMethod.status).toBe(405);
    expect(badGroupMethod.headers.get("Allow")).toBe("DELETE");

    const badSendMethod = await server.app.handle(
      jsonRequest("/api/fanout/groups/g1/send", { method: "GET", token: server.token }),
    );
    expect(badSendMethod.status).toBe(405);
    expect(badSendMethod.headers.get("Allow")).toBe("POST");

    const badGrantMethod = await server.app.handle(
      jsonRequest("/api/fanout/groups/g1/grants", { method: "GET", token: server.token }),
    );
    expect(badGrantMethod.status).toBe(405);
    expect(badGrantMethod.headers.get("Allow")).toBe("POST");

    const unknownSubpath = await server.app.handle(
      jsonRequest("/api/fanout/groups/g1/unknown", { method: "POST", token: server.token }),
    );
    expect(unknownSubpath.status).toBe(404);
  });
});
