//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `security.block_private_connector_targets`, on a server that is running.
 *
 * Each connector really dials a listener on this machine, and what became of
 * the session is read over HTTP, so nothing between the document and the
 * socket is taken on trust.
 */

import { once } from "node:events";
import { type AddressInfo, createServer } from "node:net";
import ssh2 from "ssh2";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { WebSocketServer } from "ws";
import { generateHostKey } from "../gateway/host-key.ts";
import { loadGolden } from "../testing/golden.ts";
import { type BootstrappedServer, bootstrapServer } from "./bootstrap.ts";
import { serveApp } from "./node-http.ts";

const HERE = "127.0.0.1";
const CONNECTORS: Record<"telnet" | "ssh" | "websocket", Record<string, unknown>> = {
  telnet: { host: HERE },
  ssh: { host: HERE, insecure_no_host_check: true },
  websocket: {},
};
const stops: (() => void)[] = [];

beforeAll(async () => {
  const telnet = createServer((socket) => {
    socket.on("error", () => undefined);
    stops.push(() => socket.destroy());
  });
  const ssh = new ssh2.Server({ hostKeys: [generateHostKey()] }, (connection) => {
    connection.on("error", () => undefined);
    connection.on("authentication", (context) => context.accept());
    connection.on("session", (accept) => {
      accept()
        .on("pty", (acceptPty) => acceptPty())
        .on("shell", (acceptShell) => acceptShell());
    });
  });
  const websocket = new WebSocketServer({ host: HERE, port: 0 });
  telnet.listen(0, HERE);
  ssh.listen(0, HERE);
  const servers = [telnet, ssh, websocket];
  await Promise.all(servers.map((server) => once(server, "listening")));
  stops.push(...servers.map((server) => () => void server.close()));
  const portOf = (server: { address(): unknown }) => (server.address() as AddressInfo).port;
  CONNECTORS.telnet.port = portOf(telnet);
  CONNECTORS.ssh.port = portOf(ssh);
  CONNECTORS.websocket.url = `ws://${HERE}:${portOf(websocket)}/`;
});

afterAll(() => {
  for (const stop of stops) {
    stop();
  }
});

/** What a running server says became of one session. */
async function outcome(server: BootstrappedServer): Promise<{ state: string; error: string | null }> {
  const running = await serveApp(server.app);
  try {
    await server.runtimes.startAutoStart();
    const answer = await fetch(`${running.baseUrl}/api/sessions/one`, {
      headers: { authorization: `Bearer ${server.token}` },
    });
    const status = (await answer.json()) as { lifecycle_state: string; last_error: string | null };
    return { state: status.lifecycle_state, error: status.last_error };
  } finally {
    await server.runtimes.stopAll();
    await running.close();
  }
}

/** A server whose one session is a `type`, under a deployment-wide setting. */
function serverWith(type: keyof typeof CONNECTORS, security: unknown, own: Record<string, unknown> = {}) {
  return bootstrapServer({
    document: {
      security: { block_private_connector_targets: security },
      sessions: [{ session_id: "one", connector_type: type, connector_config: { ...CONNECTORS[type], ...own } }],
    },
  });
}

const refused = { state: "stopped", error: expect.stringContaining("127.0.0.1") };
const reached = { state: "running", error: null };

interface BlockRow {
  connector_type: keyof typeof CONNECTORS;
  server: boolean;
  session: boolean | null;
  effective: boolean;
}

const rows = loadGolden<{ session_private_block: BlockRow[] }>("security_connectors_golden.json").session_private_block;

describe("a session that lands on a private address", () => {
  it("has every row", () => {
    expect(rows).toHaveLength(18);
  });

  it.each(rows)("$connector_type: server $server, session $session, refused $effective", async (row) => {
    const own = row.session === null ? {} : { block_private_connector_targets: row.session };
    expect(await outcome(serverWith(row.connector_type, row.server, own))).toEqual(row.effective ? refused : reached);
  });

  it.each(["telnet", "ssh", "websocket"] as const)("%s: whichever way a setting is written", async (type) => {
    expect(await outcome(serverWith(type, "yes"))).toEqual(refused);
    expect(await outcome(serverWith(type, "false"))).toEqual(reached);
    // A connector's own settings have no schema, so any value but an empty one is a yes.
    expect(await outcome(serverWith(type, false, { block_private_connector_targets: "yes" }))).toEqual(refused);
    expect(await outcome(serverWith(type, false, { block_private_connector_targets: "" }))).toEqual(reached);
  });
});

describe("the mode a connector is built in", () => {
  it("is the session's own", async () => {
    const server = bootstrapServer({
      document: { sessions: [{ session_id: "one", input_mode: "hijack", connector_config: { input_mode: "open" } }] },
    });
    await server.runtimes.startAutoStart();
    expect(await server.runtimes.connector("one")?.getAnalysis()).toContain("input_mode: hijack");
    await server.runtimes.stopAll();
  });
});
