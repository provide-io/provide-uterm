//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache, dialTcp } from "../../egress/index.ts";
import { MAX_WAITING_CHARS } from "../../hub/index.ts";
import { loadGolden, must } from "../../testing/golden.ts";
import { OutboundWire } from "../../testing/outbound-wire.ts";
import { pamEvent } from "../../testing/pam-login.ts";
import { recording } from "../../testing/recording-logger.ts";
import { serve } from "../../testing/served.ts";
import { ANSWER, type Answer, type ServedTunnel, tunnelServer } from "../../testing/tunnel-server.ts";
import { CHANNEL_DATA, CHANNEL_HTTP, FLAG_EOF, type TunnelFrame } from "../../tunnel/index.ts";
import type { TunnelClient } from "../../tunnelclient/index.ts";
import { SessionHub } from "../session-hub.ts";
import type { BrowserPeer } from "../ws/browser-peer.ts";
import { Bridge, connectRelayTunnel, Relay, type RelaySettings } from "./relay.ts";

const ADDRESS = "192.0.2.1";
const TUNNEL = { ...ANSWER, ws_endpoint: "ws://relay.example/tunnel/t1" };

beforeEach(() => clearEgressCache());

/** The way to a server on this machine, whatever it is called. */
function wayTo(url: string): RelaySettings {
  const port = Number(new URL(url).port);
  return {
    url: "http://relay.example/uterm//",
    token: "relay-token",
    resolve: async () => [ADDRESS],
    dial: (_address, _port, timeoutS) => dialTcp("127.0.0.1", port, timeoutS),
  };
}

describe("an event for the relay", () => {
  it("says who logged in, and nothing that only counts on this machine", async () => {
    const other = await tunnelServer();
    const relay = new Relay(wayTo(other.url), new SessionHub());
    const login = pamEvent({
      mode: "capture",
      captureSocket: "/run/x.sock",
      startTicks: 9,
      sshAuthInfo: ["publickey"],
    });
    await relay.forward(login);
    await relay.forward({ ...login, event: "close" });
    const said = { username: "ada", tty: "/dev/pts/3", pid: 7 };
    expect(other.asked.map(({ path, body }) => [path, body])).toEqual([
      ["/uterm/api/pam-events", { event: "open", ...said, mode: "capture" }],
      ["/uterm/api/pam-events", { event: "close", ...said }],
    ]);
    expect(other.asked[0]?.headers).toMatchObject({
      authorization: "Bearer relay-token",
      "content-type": "application/json",
    });
  });

  it.each([
    [199 + 101, "HTTP 300"],
    [503, "HTTP 503"],
  ])("that is answered with %i is told of in the log", async (status, reason) => {
    const { logger, events } = recording();
    const other = await tunnelServer({ status, body: "secret page" });
    await new Relay(wayTo(other.url), new SessionHub({ logger })).forward(pamEvent());
    expect(JSON.stringify(events("pam_relay_forward_failed"))).not.toContain(reason);
    expect(events("pam_relay_forward_failed")).toEqual([{ error: "Error" }]);
  });

  it("is dropped when nobody is there, without the token in the log", async () => {
    const { logger, lines, events } = recording();
    const dial = () => Promise.reject(new Error("ECONNREFUSED"));
    await new Relay({ ...wayTo("http://x:1"), dial }, new SessionHub({ logger })).forward(pamEvent());
    expect(events("pam_relay_forward_failed")).toHaveLength(1);
    expect(JSON.stringify(lines)).not.toContain("relay-token");
  });
});

/** A session here whose terminal is shown over there. */
async function shown(writable = true, answer: Answer = { body: TUNNEL }) {
  const other = await tunnelServer(answer);
  const log = recording();
  const server = serve([{ session_id: "one", input_mode: "hijack" }], {}, { logger: log.logger });
  await server.runtimes.start("one");
  const relay = new Relay(wayTo(other.url), server.hub);
  const bridge = await relay.bridge("one", "ada (3) [live]", writable);
  const tunnel = await other.tunnel();
  const typed = vi.spyOn(server.hub, "sendWorker");
  return { other, server, bridge, tunnel, typed, log };
}
/** Output of the session. */
const print = (hub: SessionHub, data: string) => hub.router.broadcast("one", { type: "term", data, ts: 0 });
const viewers = ({ hub }: { hub: SessionHub }) => hub.registry.get("one")?.browsers.size ?? 0;
const saw = (tunnel: ServedTunnel, text: string) =>
  vi.waitFor(() => expect(tunnel.text(CHANNEL_DATA)).toContain(text), 5000);

describe("a terminal on the relay", () => {
  it("is a tunnel with the session's name, that shows what is printed", async () => {
    const { other, server, tunnel, bridge } = await shown();
    expect(other.asked.map(({ path, body }) => [path, body])).toEqual([
      ["/uterm/api/tunnels", { session_id: "one", display_name: "ada (3) [live]", tunnel_type: "terminal" }],
    ]);
    expect(tunnel.headers.authorization).toBe("Bearer worker-token");
    await vi.waitFor(() => expect(tunnel.controls()).toHaveLength(1));
    expect(tunnel.controls()).toEqual([
      { type: "open", channel: CHANNEL_DATA, tunnel_type: "terminal", term_size: [80, 24] },
    ]);
    await print(server.hub, "grüße\r\n");
    await saw(tunnel, "grüße\r\n");
    // The frames that are for browsers are no output.
    expect(tunnel.text(CHANNEL_DATA)).not.toContain('"type"');
    await bridge.stop();
  });

  it("shows what was on the screen before there was a tunnel", async () => {
    const other = await tunnelServer({ body: TUNNEL });
    const { hub, runtimes } = serve([{ session_id: "one" }], {});
    await runtimes.start("one");
    const screen = () => hub.registry.get("one")?.lastSnapshot?.screen;
    await vi.waitFor(() => expect(screen()).toEqual(expect.stringMatching(/\S/)));
    const first = String(screen()).trim().split("\n")[0] as string;
    const bridge = await new Relay(wayTo(other.url), hub).bridge("one", "x", true);
    await saw(await other.tunnel(), first.trim());
    await bridge.stop();
  });

  it("takes keystrokes, in pieces too, and only from the terminal's channel", async () => {
    const { tunnel, typed, bridge } = await shown();
    const [first, second] = [Buffer.from("aé").subarray(0, 2), Buffer.from("é").subarray(1)];
    tunnel.say(CHANNEL_HTTP, "no");
    tunnel.say(CHANNEL_DATA, first);
    tunnel.say(CHANNEL_DATA, second);
    await vi.waitFor(() => expect(typed).toHaveBeenCalledTimes(2));
    expect(typed.mock.calls.map(([id, frame]) => [id, frame.type, frame.data])).toEqual([
      ["one", "input", "a"],
      ["one", "input", "é"],
    ]);
    expect(typed.mock.calls[0]?.[1].ts).toEqual(expect.any(Number));
    await bridge.stop();
  });

  it("only shows a captured one", async () => {
    const { server, tunnel, typed, bridge } = await shown(false);
    tunnel.say(CHANNEL_DATA, "rm -rf /");
    await print(server.hub, "still here");
    await saw(tunnel, "still here");
    await bridge.stop();
    expect(typed).not.toHaveBeenCalled();
  });

  it.each<[string, (made: Awaited<ReturnType<typeof shown>>) => unknown]>([
    ["when it is stopped", ({ bridge }) => bridge.stop()],
    ["when the relay says so", ({ tunnel }) => tunnel.say(CHANNEL_DATA, "", FLAG_EOF)],
    ["when the relay is gone", ({ tunnel }) => tunnel.ws.terminate()],
  ])("ends %s, and leaves nobody at the session", async (_when, end) => {
    const made = await shown();
    expect(viewers(made.server)).toBe(1);
    const closed = new Promise((resolve) => made.tunnel.ws.once("close", resolve));
    await end(made);
    await closed;
    await vi.waitFor(() => expect(viewers(made.server)).toBe(0));
    expect(made.log.events("pam_tunnel_ended")).toEqual([{ session_id: "one" }]);
    // It has ended already.
    await made.bridge.stop();
  });

  it("ends with a session that throws its viewers out", async () => {
    const { server, tunnel, log } = await shown();
    const closed = new Promise((resolve) => tunnel.ws.once("close", resolve));
    const [viewer] = server.hub.registry.get("one")?.browsers.keys() ?? [];
    (viewer as BrowserPeer).close(4403, "gone");
    await closed;
    await vi.waitFor(() => expect(log.events("pam_tunnel_ended")).toHaveLength(1));
    expect(viewers(server)).toBe(0);
  });
});

describe("a relay that is slow", () => {
  /** A tunnel that takes nothing while it is held up, and says nothing. */
  function slowTunnel() {
    const sent: string[] = [];
    let go: () => void = () => undefined;
    let open = Promise.resolve();
    const hold = () => {
      open = new Promise<void>((resolve) => {
        go = resolve;
      });
    };
    let hangUp: (error: Error) => void = () => undefined;
    const client = {
      sendData: async (data: Uint8Array) => {
        await open;
        sent.push(Buffer.from(data).toString());
      },
      recv: () =>
        new Promise<TunnelFrame>((_resolve, reject) => {
          hangUp = reject;
        }),
      close: async () => hangUp(new Error("closed")),
    };
    return { client: client as unknown as TunnelClient, sent, hold, go: () => go() };
  }

  it("has the screen drawn before there is output, and once some was dropped", async () => {
    const hub = new SessionHub();
    const asked = vi.spyOn(hub.presence, "requestScreenFor").mockResolvedValue(undefined);
    const { client, sent, hold, go } = slowTunnel();
    const bridge = await Bridge.over(client, hub, "one", false);
    const relay = () => [...(hub.registry.get("one")?.browsers.keys() ?? [])][0];
    const screen = { type: "snapshot", screen: "a\nb", cols: 80, rows: 24 };
    await hub.router.broadcast("one", screen);
    await print(hub, "first");
    // Drawn by its output already.
    await hub.router.broadcast("one", { ...screen, screen: "b" });
    await vi.waitFor(() => expect(sent.at(-1)).toBe("first"));
    hold();
    await print(hub, "held up");
    await new Promise((resolve) => setTimeout(resolve, 20));
    await print(hub, "x".repeat(MAX_WAITING_CHARS + 1));
    go();
    await vi.waitFor(() =>
      expect(asked.mock.calls).toEqual([
        ["one", relay()],
        ["one", relay()],
      ]),
    );
    await hub.router.broadcast("one", { ...screen, screen: "c" });
    await hub.router.broadcast("one", { ...screen, screen: "d" });
    await print(hub, "after");
    await vi.waitFor(() => expect(sent.at(-1)).toBe("after"));
    expect(sent.filter((text) => text.includes("\x1b[2J"))).toEqual(["\x1b[H\x1b[2Ja\r\nb", "\x1b[H\x1b[2Jc"]);
    expect(sent.join("")).not.toContain("xxx");
    await bridge.stop();
  });
});

describe("a tunnel that cannot be had", () => {
  it.each<[string, Answer]>([
    ["the relay's answer names no tunnel", { body: "null" }],
    ["the relay's answer names no tunnel", { body: { ws_endpoint: "ws://relay.example/t" } }],
    ["the relay's answer names no tunnel", { body: { worker_token: "t" } }],
    ["HTTP 500", { status: 500, body: {} }],
    ["the relay names no WebSocket", { body: ANSWER }],
  ])("is an error: %s", async (reason, answer) => {
    await expect(shown(true, answer)).rejects.toThrow(reason);
  });

  it("is hung up when the session has gone meanwhile", async () => {
    const other = await tunnelServer({ body: TUNNEL });
    const { hub } = serve([]);
    vi.spyOn(hub.connections, "registerBrowser").mockRejectedValue(new Error("too many"));
    await expect(new Relay(wayTo(other.url), hub).bridge("one", "x", true)).rejects.toThrow("too many");
    const { ws } = await other.tunnel();
    await vi.waitFor(() => expect(ws.readyState).toBe(ws.CLOSED));
  });
});

const corpus = loadGolden<{
  tunnel_endpoint: {
    ws_endpoint: string;
    egress_proxy_url: string | null;
    resolved: string[];
    dialled: string | null;
    host?: string;
    port?: number;
    proxy?: string | null;
    tls?: boolean;
  }[];
  answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
}>("webhookanswers_golden.json");

describe("where the relay sends us", () => {
  const wire = new OutboundWire(["relay.example", "2001:db8::1"]);
  beforeAll(() => wire.listen());
  afterAll(() => wire.close());
  beforeEach(() => wire.reset());

  it("replays every row", () => expect(corpus.tunnel_endpoint).toHaveLength(16));

  it.each(corpus.tunnel_endpoint)("is judged: $ws_endpoint by $egress_proxy_url to $resolved", async (row) => {
    const { ws_endpoint, egress_proxy_url, resolved, dialled, host, port, proxy, tls } = row;
    wire.proxyPort = 3128;
    wire.tunnelTls = tls === true;
    const opened = connectRelayTunnel(
      ws_endpoint,
      {},
      {
        egressProxyUrl: egress_proxy_url ?? undefined,
        resolve: async () => resolved,
        dial: wire.dialler(tls === true),
        ca: wire.ca,
      },
    );
    // There is an endpoint, and it knows no WebSocket.
    await expect(opened).rejects.toThrow(
      dialled === null ? /^(?!.*Unexpected server response)/ : "Unexpected server response",
    );
    const proxied = typeof proxy === "string" && [{ address: "192.0.2.99", port: 3128 }];
    expect(wire.dialled).toEqual(dialled === null ? [] : proxied || [{ address: dialled, port }]);
    const target = ws_endpoint.endsWith("/t") ? "/t" : "/";
    const name = host === "relay.example" ? host : false;
    const heard = [
      ...(proxied ? [["proxy", `${host}:${port}`, null]] : []),
      ["endpoint", target, tls === true ? name : null],
    ];
    expect(wire.arrived.map((one) => [one.at, one.target, one.serverName])).toEqual(dialled === null ? [] : heard);
  });

  it.each(corpus.answer_limit.filter(({ webhook }) => webhook === "pam_relay_tunnel"))(
    "is read out of a mebibyte at most: $padded_to",
    async ({ body, padded_to, taken }) => {
      wire.answer = ({ target }) => ({ body: target.endsWith("/api/tunnels") ? body.padEnd(padded_to) : "" });
      const way = {
        url: "https://relay.example",
        token: "t",
        resolve: async () => [ADDRESS],
        dial: wire.dialler(true),
      };
      await expect(new Relay({ ...way, ca: wire.ca }, new SessionHub()).bridge("one", "x", true)).rejects.toThrow(
        taken ? "Unexpected server response" : /bytes|long|mebibyte/,
      );
      expect(must(wire.arrived.at(-1), "a request").target).toBe(taken ? "/t" : "/api/tunnels");
    },
  );
});
