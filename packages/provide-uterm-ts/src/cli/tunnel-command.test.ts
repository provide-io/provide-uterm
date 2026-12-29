//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts tunnel`: a local port on a tunnel, one connection after the other. */

import { once } from "node:events";
import { connect, createServer, type Socket } from "node:net";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { startCommand } from "../testing/command.ts";
import { freePort } from "../testing/free-port.ts";
import { ANSWER, type Answer, tunnelServer } from "../testing/tunnel-server.ts";
import { CHANNEL_DATA, CHANNEL_TCP, FLAG_EOF } from "../tunnel/index.ts";
import { howLong } from "./share.ts";
import { TUNNEL_COMMAND_USAGE } from "./tunnel-command.ts";

const NO_TOKEN = "--token-file=/nowhere";

/** The command on a free port, once it says that it is up. */
async function tunnelled(answer?: Answer) {
  const server = await tunnelServer(answer);
  const port = await freePort();
  const command = startCommand(["tunnel", String(port), "-s", server.url, NO_TOKEN]);
  await vi.waitFor(() => expect(command.printed.at(-1)).toBe("\nConnected. Press Ctrl+C to stop."));
  return { server, port, command, far: await server.tunnel() };
}

/** Somebody who connects to `port`, and what they are told. */
async function client(port: number): Promise<{ socket: Socket; seen(): string }> {
  const socket = connect({ port, host: "127.0.0.1", allowHalfOpen: true });
  let seen = "";
  socket.on("data", (data) => {
    seen += data;
  });
  socket.on("error", () => undefined);
  onTestFinished(() => void socket.destroy());
  await once(socket, "connect");
  return { socket, seen: () => seen };
}

describe("uterm-ts tunnel", () => {
  it("carries a connection both ways, to the end of each", async () => {
    const { server, port, command, far } = await tunnelled();
    expect(server.asked[0]?.body).toEqual({ tunnel_type: "tcp", display_name: `tcp:${port}`, local_port: port });
    expect(server.asked[0]?.headers["user-agent"]).toBe("uterm-tunnel/1.0");
    // Sent is not yet arrived.
    await vi.waitFor(() =>
      expect(far.controls()).toEqual([{ type: "open", channel: CHANNEL_TCP, tunnel_type: "tcp", local_port: port }]),
    );
    expect(command.printed.slice(0, -1)).toEqual([
      `Tunneling localhost:${port}...`,
      `  Share: ${ANSWER.share_url}`,
      ...howLong(ANSWER),
    ]);

    const { socket, seen } = await client(port);
    socket.end("question");
    await vi.waitFor(() => expect(far.text(CHANNEL_TCP)).toBe("question"));
    await vi.waitFor(() => expect(far.frames.at(-1)).toMatchObject({ channel: CHANNEL_TCP, flags: FLAG_EOF }));
    const closed = once(socket, "end");
    far.say(CHANNEL_DATA, "not for it");
    far.ws.send("x");
    far.say(CHANNEL_TCP, "ans");
    far.say(CHANNEL_TCP, "wer");
    far.say(CHANNEL_TCP, "", FLAG_EOF);
    await closed;
    expect(seen()).toBe("answer");
    expect(await command.stop()).toBe(0);
    await expect(client(port)).rejects.toThrow();
  });

  it("shows no link that there is none of", async () => {
    const { command } = await tunnelled({ body: { ...ANSWER, share_url: null } });
    expect(command.printed).toHaveLength(2);
  });

  it("ends when the tunnel does, and says so", async () => {
    const { port, command, far } = await tunnelled();
    const { socket } = await client(port);
    const closed = once(socket, "close");
    far.ws.close(4410, "revoked");
    expect(await command.code).toBe(1);
    expect(command.said).toEqual(["uterm-ts tunnel: the server has ended the tunnel: revoked"]);
    socket.end();
    await closed;
  });

  it("asks for no tunnel for a port that somebody has, and lets nobody in before there is one", async () => {
    const taken = createServer().listen(0, "127.0.0.1");
    await once(taken, "listening");
    onTestFinished(() => void taken.close());
    const { port } = taken.address() as { port: number };
    const server = await tunnelServer("nothing");
    const command = startCommand(["tunnel", String(port), "-s", server.url, NO_TOKEN]);
    expect(await command.code).toBe(1);
    expect(command.said[0]).toContain("EADDRINUSE");
    expect(server.asked).toEqual([]);

    const free = await freePort();
    const early = startCommand(["tunnel", String(free), "-s", server.url, NO_TOKEN]);
    await vi.waitFor(() => expect(server.asked).toHaveLength(1));
    const { socket } = await client(free);
    await vi.waitFor(() => expect(socket.readableEnded).toBe(true));
    expect(await early.stop()).toBe(0);
  });

  it.each([
    [["-s", "http://h"], "one PORT is needed"],
    [["1", "2", "-s", "http://h"], "one PORT is needed"],
    [["0", "-s", "http://h"], 'PORT must be a number from 1 to 65535, got "0"'],
    [["1"], "--server is needed"],
  ] as [string[], string][])("cannot be called with %j", async (argv, why) => {
    const command = startCommand(["tunnel", ...argv]);
    expect(await command.code).toBe(2);
    expect(command.said).toEqual([why, TUNNEL_COMMAND_USAGE]);
  });
});
