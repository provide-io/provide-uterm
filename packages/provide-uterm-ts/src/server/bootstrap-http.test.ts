//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { bootstrapServer, SERVER_VERSION, ServerBootstrapError } from "./bootstrap.ts";
import { SESSION_HUB_REST_ACQUIRE_RATE, SESSION_HUB_REST_SEND_RATE } from "./session-hub.ts";

const BASE = "http://127.0.0.1:0";

describe("bootstrapping", () => {
  it("reports the package's own version, which is the reference's field for field", () => {
    // Held against package.json rather than read from it, so nothing in the
    // request path has to reach a filesystem a Worker does not have — and so
    // a release that bumped one and not the other fails here.
    const manifest = JSON.parse(readFileSync(join(import.meta.dirname, "..", "..", "package.json"), "utf8")) as {
      version: string;
    };
    expect(SERVER_VERSION).toBe(manifest.version);
  });

  it("refuses dev_token on an address something else could reach", async () => {
    // A refusal rather than a warning: a warning in a startup log is a thing
    // nobody reads until afterwards, and by then the stub IdP is listening on
    // a routable address.
    expect(() => bootstrapServer({ authMode: "dev_token", document: { server: { host: "0.0.0.0" } } })).toThrow(
      ServerBootstrapError,
    );
    // The exact message, not just the error class: an operator reads this to
    // know which line of their config to change, and a message emptied down
    // to the class name would still throw the right type here.
    expect(() => bootstrapServer({ authMode: "dev_token", document: { server: { host: "0.0.0.0" } } })).toThrow(
      "auth.mode='dev_token' is only permitted when server.host is a loopback address " +
        "(127.0.0.1, localhost, or ::1). Got: 0.0.0.0",
    );
  });

  it("allows dev_token on each of the loopback names", () => {
    for (const host of ["127.0.0.1", "localhost", "::1"]) {
      expect(() => bootstrapServer({ authMode: "dev_token", document: { server: { host } } })).not.toThrow();
    }
  });

  it("allows dev_token on a loopback host written with surrounding whitespace", () => {
    // The comparison is against a trimmed, lower-cased host. Without the
    // trim, a document that (however unusually) wrote the bind with
    // surrounding whitespace would fail the loopback membership check and
    // refuse to start a perfectly loopback-bound server.
    expect(() =>
      bootstrapServer({ authMode: "dev_token", document: { server: { host: " 127.0.0.1 " } } }),
    ).not.toThrow();
  });

  it("recognises dev_token written with surrounding whitespace", () => {
    // Same trim, the other operand: an authMode override of " dev_token "
    // must still be read as the mode it names.
    expect(() =>
      bootstrapServer({ authMode: " dev_token ", document: { server: { host: "127.0.0.1" } } }),
    ).not.toThrow();
    expect(bootstrapServer({ authMode: " dev_token ", document: { server: { host: "127.0.0.1" } } }).token).not.toBe(
      "",
    );
  });

  it("refuses the modes that were removed", () => {
    for (const mode of ["dev", "none"]) {
      expect(() => bootstrapServer({ authMode: mode })).toThrow(ServerBootstrapError);
    }
    // The exact message too, naming both removed spellings and what to use
    // instead — not just that some ServerBootstrapError was thrown.
    expect(() => bootstrapServer({ authMode: "dev" })).toThrow(
      "AUTH_MODE=dev and 'none' have been removed for security reasons. " +
        "Use 'dev_token' for local development or 'jwt' for production.",
    );
  });

  it("captures a real startup time when no now() is given, so uptime actually grows", async () => {
    // Every other bootstrap test in this file injects `now`; without one,
    // startupTime must come from a real clock. uptimeSeconds treats any
    // non-positive (or undefined) startupTime as "no start recorded" and
    // reports exactly zero — which a near-instant, correctly-captured
    // startupTime could *also* round to, so the only assertion that actually
    // tells the two apart is that uptime keeps moving once real time has
    // passed.
    const { app } = bootstrapServer({ document: { auth: JWT_AUTH } });
    await new Promise((resolve) => setTimeout(resolve, 20));
    const health = (await (await app.handle(new Request(`${BASE}/api/health`))).json()) as { uptime_s: number };
    expect(health.uptime_s).toBeGreaterThan(0);
  });

  it("runs in whatever mode the configuration named when nobody overrode it", () => {
    // The default configuration names `dev_token`, so a bootstrap with no
    // mode argument is the one a deployment gets.
    expect(bootstrapServer().auth.mode).toBe("jwt");
    expect(bootstrapServer({ document: { auth: JWT_AUTH } }).token).toBe("");
  });

  it("mints no token in a mode that has no stub identity provider", () => {
    const { token, auth } = bootstrapServer({ document: { auth: JWT_AUTH } });
    expect(token).toBe("");
    expect(auth.mode).toBe("jwt");
  });

  it("collapses dev_token to jwt, so there is one authentication path", () => {
    const { auth, token } = bootstrapServer({ authMode: "dev_token", now: () => 1_700_000_000 });
    expect(auth.mode).toBe("jwt");
    expect(token).not.toBe("");
  });

  it("takes the configured sessions, and health reports where the state is kept", async () => {
    const { app, registry } = bootstrapServer({
      document: { auth: JWT_AUTH, sessions: [{ session_id: "one" }] },
    });
    expect(registry.definitions().map((one) => one.session_id)).toEqual(["one"]);
    const health = (await (await app.handle(new Request(`${BASE}/api/health`))).json()) as Record<string, unknown>;
    expect(health.control_plane_backend).toBe("memory");
    expect(health.active_sessions).toBe(1);
  });

  it("hands the hub the REST ceilings the configuration set", () => {
    // The keys are the operator's, so they have to reach the limiter the
    // routes charge against — a configured ceiling that stopped at the
    // document would be a limit nobody applied.
    const { hub } = bootstrapServer({
      document: { auth: JWT_AUTH, rest_acquire_rate_limit_per_sec: 2, rest_send_rate_limit_per_sec: 7 },
    });
    expect(hub.limiter.restAcquireRate).toBe(2);
    expect(hub.limiter.restSendRate).toBe(7);
  });

  it("leaves the hub on its own defaults when the configuration says nothing", () => {
    const { hub } = bootstrapServer({ document: { auth: JWT_AUTH } });
    expect(hub.limiter.restAcquireRate).toBe(SESSION_HUB_REST_ACQUIRE_RATE);
    expect(hub.limiter.restSendRate).toBe(SESSION_HUB_REST_SEND_RATE);
  });

  it("reads the clock itself when nobody hands it one", () => {
    const before = Math.trunc(Date.now() / 1000);
    const { registry } = bootstrapServer({ document: { auth: JWT_AUTH } });
    const created = Date.parse(registry.definitions()[0]?.created_at as string) / 1000;
    expect(created).toBeGreaterThanOrEqual(before - 1);
  });

  it("threads its own clock into the session runtimes it builds", async () => {
    // SessionRuntimes stamps `stopped_at` from whatever clock it was built
    // with. If bootstrapServer stopped passing its own `now` through, the
    // runtimes would fall back to a real wall clock instead — silently
    // diverging from every other clock this server reports on.
    const { registry, runtimes } = bootstrapServer({ authMode: "dev_token", now: () => 424242 });
    await runtimes.startAutoStart();
    await runtimes.stopAll();
    expect(registry.status(registry.definitions()[0]?.session_id ?? "")?.stopped_at).toBe(424242);
  });
});
