//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which role of a caller a policy is told. */

import { describe, expect, it } from "vitest";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { ADMIN, ask, serve } from "../testing/served.ts";
import { FakeSocket, settled } from "../testing/socket-harness.ts";
import type { BootstrapOptions } from "./bootstrap.ts";
import { policyRole } from "./policy-role.ts";
import type { SocketHandler } from "./ws/connection.ts";

describe("the role a policy is told", () => {
  it.each([
    [["viewer"], {}, "viewer", "viewer"],
    [["viewer", "operator"], {}, "operator", "viewer"],
    [["admin"], {}, "admin", "viewer"],
    [["viewer"], { admin: true, operator: true }, "viewer", "admin"],
    [["viewer"], { is_admin: "yes" }, "viewer", "admin"],
    [["viewer"], { admin: false, operator: 1 }, "viewer", "operator"],
    [["admin"], { admin: 0, is_admin: "", operator: [] }, "admin", "viewer"],
  ])("of %j with the claims %j is %s, or %s by the claims", (roles, claims, delegated, own) => {
    const caller = { roles: new Set(roles), claims };
    expect([policyRole(caller, true), policyRole(caller, false)]).toEqual([delegated, own]);
  });

  it("is viewer without any claims", () => expect(policyRole({ roles: new Set(["admin"]) }, false)).toBe("viewer"));

  it.each([
    [true, "admin"],
    [false, "viewer"],
  ])("is chosen by auth.delegate_roles: %s", async (delegate, role) => {
    const told: string[] = [];
    const options: BootstrapOptions = {
      inputPolicy: {
        interceptInput: async (_data, context) => {
          told.push(`input ${context.role}`);
          return { action: "deny", timeoutS: 60 };
        },
      },
      outputPolicy: async (reader) => {
        told.push(`output ${reader.role}`);
        return [];
      },
    };
    const server = serve(
      [{ session_id: "s1", input_mode: "hijack" }],
      { auth: { ...JWT_AUTH, delegate_roles: delegate } },
      options,
    );
    try {
      await server.runtimes.start("s1");
      const upgrade = new Request("http://127.0.0.1/ws/browser/s1/term", { headers: ADMIN });
      const browser = new FakeSocket().serve((await server.app.upgrade(upgrade)) as SocketHandler);
      await settled();
      await browser.say({ type: "hijack_request" });
      await browser.say({ type: "input", data: "x" });
      await browser.leave();
      const lease = await ask(server, "POST", "/worker/s1/hijack/acquire", { owner: "root" });
      const { hijack_id: id } = lease.body;
      expect((await ask(server, "POST", `/worker/s1/hijack/${id}/send`, { keys: "ls" })).status).toBe(403);
      expect(new Set(told)).toEqual(new Set([`input ${role}`, `output ${role}`]));
      expect(told.filter((one) => one.startsWith("input"))).toHaveLength(2);
    } finally {
      await server.runtimes.stopAll();
    }
  });
});
