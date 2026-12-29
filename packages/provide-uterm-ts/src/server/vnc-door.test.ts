//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who gets to a console over the VNC socket: every row that the reference recorded. */

import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { identityIn } from "../auth/tenancy.ts";
import { clearEgressCache } from "../egress/index.ts";
import * as gui from "../gui/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { ask, bearer, converse, serve } from "../testing/served.ts";
import { built, follow } from "../testing/sharing.ts";
import type { FakeSocket } from "../testing/socket-harness.ts";
import { tunnelsOf } from "./tunnels.ts";

vi.mock("../gui/index.ts", { spy: true });

interface Case {
  who: { subject: string; role: string; scopes: string[] } | null;
  link: "share" | "control" | null;
  session: boolean;
  lease: "live" | "expired" | "none";
  lease_of: string | null;
  session_tenant: string | null;
  lease_tenant: string | null;
  policy: Record<string, boolean> | "error" | null;
  dialled: boolean;
  close: [number, string | null];
  attach: number;
}
const { cases } = loadGolden<{ cases: Case[] }>("vncdoor_golden.json");

const wire = new OutboundWire(["policy.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
  vi.mocked(gui.dialConsole).mockReset().mockRejectedValue(new Error("nobody there"));
});

const POLICY = { authz_webhook_url: "https://policy.example/decide" };
const LEASE = "00000000-0000-0000-0000-0000000000ab";

/** A server as each case has it, and what its caller comes with. */
async function build({ who, link, session, policy, lease, lease_of, session_tenant, lease_tenant }: Case) {
  const document = {
    auth: JWT_AUTH,
    graphical_targets: [
      { target_id: "console", tenant_id: "acme", protocol: "rfb", target_address: "127.0.0.1:1" },
      { target_id: "stub", tenant_id: "acme", protocol: "memory" },
    ],
    ...(policy === null ? {} : { governance: POLICY }),
  };
  const outbound = { resolve: async () => ["93.184.216.34"], dial: wire.dialler(true), ca: wire.ca };
  const sessions = session
    ? [{ session_id: "s1", owner: "alice", tenant_id: session_tenant, visibility: "private" }]
    : [];
  const { server, app } = built(() => serve(sessions, document, { outbound }));
  wire.answer = ({ body }) =>
    policy === "error"
      ? { status: 503 }
      : { body: JSON.stringify({ allow: policy?.[JSON.parse(body).action] ?? false }) };
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
  if (lease !== "none") {
    const now = server.hub.monotonic();
    must(server.hub.registry.get("s1"), "a worker").hijackSession = {
      hijackId: LEASE,
      owner: "page",
      acquiredBy: lease_of === null ? undefined : identityIn(lease_tenant, lease_of),
      leaseExpiresAt: now + (lease === "live" ? 600 : -60),
    };
  }
  const grant = tunnelsOf(app).open("s1", { type: "terminal", ttlS: 3600, clientAddress: undefined });
  const invite = link === "share" ? grant.shareInvite : grant.controlInvite;
  const headers = {
    ...(who === null ? {} : bearer(who.subject, [who.role], "acme", who.scopes.join(" ") || undefined)),
    ...(link === null ? {} : (await follow(server, `/s/s1?invite=${invite}`)).held),
  };
  return { server, headers };
}

it.each(cases)(
  "answers $who.subject ($who.scopes) with link $link, session $session of $session_tenant, a $lease lease of $lease_of of $lease_tenant, policy $policy",
  async (one) => {
    const { server, headers } = await build(one);
    const socket = await converse(server, `/worker/s1/hijack/${LEASE}/gui/vnc?target_id=console`, headers);
    const close =
      typeof socket === "number"
        ? [socket, null]
        : await vi.waitFor(() => {
            const { code, reason } = must((socket as FakeSocket).closed, "an end");
            return [code, reason];
          });
    const dialled = vi.mocked(gui.dialConsole).mock.calls.length > 0;
    const attach = (await ask(server, "POST", "/worker/s1/gui/attach", { target_id: "stub" }, headers)).status;
    expect({ dialled, close, attach }).toEqual({ dialled: one.dialled, close: one.close, attach: one.attach });
  },
);
