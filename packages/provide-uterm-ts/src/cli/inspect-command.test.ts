//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts inspect`: what is said of it, and when it ends. */

import { once } from "node:events";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { startCommand } from "../testing/command.ts";
import { freePort } from "../testing/free-port.ts";
import { ANSWER, tunnelServer } from "../testing/tunnel-server.ts";
import { CHANNEL_HTTP } from "../tunnel/index.ts";
import { INSPECT_USAGE } from "./inspect-command.ts";
import { howLong } from "./share.ts";

const NO_TOKEN = "--token-file=/nowhere";

/** The command in front of a target that answers "ok", once it says where it listens. */
async function inspecting(...more: string[]) {
  const target = createServer((_request, response) => void response.end("ok")).listen(0, "127.0.0.1");
  await once(target, "listening");
  onTestFinished(() => {
    target.close();
    target.closeAllConnections();
  });
  const server = await tunnelServer();
  const { port } = target.address() as AddressInfo;
  const command = startCommand(["inspect", String(port), "-s", server.url, NO_TOKEN, ...more]);
  await vi.waitFor(() => expect(command.said[0]).toMatch(/^proxy listening on /));
  const url = String(command.said[0]).replace("proxy listening on ", "").replace("localhost", "127.0.0.1");
  return { server, command, port, url, far: await server.tunnel() };
}

describe("uterm-ts inspect", () => {
  it("shows the traffic of a port", async () => {
    const { server, command, port, url, far } = await inspecting();
    expect(server.asked[0]?.body).toEqual({ tunnel_type: "http", display_name: `http:${port}`, local_port: port });
    expect(server.asked[0]?.headers["user-agent"]).toBe("uterm-inspect/1.0");
    expect(command.printed).toEqual([
      `Creating tunnel... done (${ANSWER.tunnel_id})`,
      `Inspecting HTTP traffic on localhost:${port}`,
      `  Share: ${ANSWER.share_url}`,
      ...howLong(ANSWER),
      "Press Ctrl+C to stop.\n",
    ]);
    expect(await (await fetch(`${url}/x`)).text()).toBe("ok");
    expect(command.said[1]).toBe("\u2192 GET /x (0B)");
    await vi.waitFor(() => expect(far.text(CHANNEL_HTTP)).toContain('"http_res"'));
    expect(await command.stop()).toBe(0);
    await expect(fetch(url)).rejects.toThrow();
  });

  it("holds requests when told to, for as long as told", async () => {
    const listenPort = await freePort();
    const { command, url } = await inspecting(
      "--intercept",
      "--intercept-timeout=1.0",
      "--intercept-timeout-action=drop",
      `--listen-port=${listenPort}`,
    );
    expect(url).toBe(`http://127.0.0.1:${listenPort}`);
    expect(command.printed).toContain("  Intercept: ON (timeout: 1.0s, action: drop)");
    expect((await fetch(url)).status).toBe(502);
  });

  it("ends when the tunnel does, and says so", async () => {
    const { command, far } = await inspecting();
    far.ws.close(4410, "revoked");
    expect(await command.code).toBe(1);
    expect(command.said.at(-1)).toBe("uterm-ts inspect: the server has ended the tunnel: revoked");
  });

  it.each([
    [["-s", "http://h"], "one PORT is needed"],
    [["1", "2", "-s", "http://h"], "one PORT is needed"],
    [["0", "-s", "http://h"], 'PORT must be a number from 1 to 65535, got "0"'],
    [["1"], "--server is needed"],
    ...["0.9", "86401", "nan", "-1", ""].map((seconds) => [
      ["1", "-s", "http://h", `--intercept-timeout=${seconds}`],
      `--intercept-timeout must be a number of seconds from 1 to 86400, got "${seconds}"`,
    ]),
    [
      ["1", "-s", "http://h", "--intercept-timeout-action=wait"],
      '--intercept-timeout-action must be forward or drop, got "wait"',
    ],
  ] as [string[], string][])("cannot be called with %j", async (argv, why) => {
    const command = startCommand(["inspect", ...argv]);
    expect(await command.code).toBe(2);
    expect(command.said).toEqual([why, INSPECT_USAGE]);
  });
});
