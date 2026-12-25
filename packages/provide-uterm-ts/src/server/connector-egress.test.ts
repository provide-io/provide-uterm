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
import { connect, createServer, type Server, type Socket } from "node:net";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  registerConnector,
  SshReadTimeout,
  SshSessionConnector,
  TelnetSessionConnector,
  WebSocketSessionConnector,
  WsReadTimeout,
} from "../connectors/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { type BootstrappedServer, bootstrapServer } from "./bootstrap.ts";
import { serveApp } from "./node-http.ts";

let listener: Server;
let port: number;
const accepted = new Set<Socket>();

/** Open a socket to the listener and give what every connector asks of one. */
async function dial() {
  const socket = connect({ host: "127.0.0.1", port });
  await once(socket, "connect");
  const close = async (): Promise<void> => void socket.destroy();
  return { peerIp: () => socket.remoteAddress, close, isOpen: () => !socket.destroyed };
}

beforeAll(async () => {
  listener = createServer((socket) => {
    accepted.add(socket);
    socket.on("error", () => {});
  });
  listener.listen(0, "127.0.0.1");
  await once(listener, "listening");
  port = (listener.address() as { port: number }).port;

  registerConnector("telnet", (id, name, config) => {
    let open: Awaited<ReturnType<typeof dial>> | undefined;
    return new TelnetSessionConnector(id, name, config, {
      transport: {
        connect: async () => {
          open = await dial();
        },
        disconnect: async () => open?.close(),
        isConnected: () => open?.isOpen() ?? false,
        peerIp: () => open?.peerIp(),
        receive: async () => new Uint8Array(),
        send: async () => {},
      },
    });
  });
  registerConnector(
    "ssh",
    (id, name, config) =>
      new SshSessionConnector(id, name, config, {
        connect: async () => {
          const { peerIp, close } = await dial();
          return {
            peerIp,
            closeConnection: close,
            closeProcess: async () => {},
            writeEof: async () => {},
            write: async () => {},
            read: async () => {
              throw new SshReadTimeout();
            },
          };
        },
      }),
  );
  registerConnector(
    "websocket",
    (id, name, config) =>
      new WebSocketSessionConnector(id, name, config, {
        connect: async () => {
          const { peerIp, close } = await dial();
          return {
            peerIp,
            close,
            send: async () => {},
            receive: async () => {
              throw new WsReadTimeout();
            },
          };
        },
      }),
  );
});

afterAll(() => {
  for (const socket of accepted) {
    socket.destroy();
  }
  listener.close();
});

const CONNECTORS = {
  telnet: { host: "console.example" },
  ssh: { host: "console.example", insecure_no_host_check: true },
  websocket: { url: "ws://console.example/" },
};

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
