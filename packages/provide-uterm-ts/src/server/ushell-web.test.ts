//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where the commands of a hosted `ushell` may go, line by line, against the reference over real sockets. */

import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { BANNER, CLEAR_SCREEN, PROMPT } from "../shell/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { converse, serve } from "../testing/served.ts";
import { type FakeSocket, settled } from "../testing/socket-harness.ts";
import { ushellSend } from "./ushell-web.ts";

interface Page {
  status: number;
  body: string;
  location: string | null;
}

interface Row {
  name: string;
  block: boolean | null;
  proxy: string | null;
  line: string;
  dialled: { address?: string; proxy?: string; url: string }[] | null;
  output: string;
}

const golden = loadGolden<{ hosts: Record<string, string[]>; pages: Record<string, Page>; rows: Row[] }>(
  "ushellegress_golden.json",
);
const PROXY_PORT = 3128;
const LOST: Page = { status: 404, body: "nothing here", location: null };
const headersOf = ({ location }: Page): Record<string, string> => (location === null ? {} : { Location: location });

const wire = new OutboundWire(["web.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
afterEach(() => {
  wire.reset();
  vi.unstubAllGlobals();
});

const resolve = async (host: string) => {
  const addresses = golden.hosts[host];
  if (addresses === undefined) {
    throw new Error("no such host");
  }
  return addresses;
};

/** A server with a running shell, and an admin's browser on it. */
async function shell(security: Record<string, unknown>) {
  const server = serve(
    [{ session_id: "s1", connector_type: "ushell", connector_config: { send: "a session's own" } }],
    { security },
    { outbound: { resolve, dial: wire.dialler(false) } },
  );
  await server.runtimes.start("s1");
  const browser = (await converse(server, "/ws/browser/s1/term")) as FakeSocket;
  await settled();
  // The welcome was before its time: it has the screen.
  expect(browser.of("snapshot").at(-1)?.screen).toContain(PROMPT);
  return { server, browser };
}
const outputOf = (browser: FakeSocket) =>
  browser.received.flatMap(({ type, data }) => (type === "data" ? [String(data)] : [])).join("");

describe("security.ushell_block_private_addresses", () => {
  it.each(golden.rows)("$name", async ({ block, proxy, line, dialled, output }) => {
    const security = block === null ? {} : { ushell_block_private_addresses: block };
    const { server, browser } = await shell({ ...security, egress_proxy_url: proxy });
    const asked: string[] = [];
    vi.stubGlobal("fetch", async (url: string) => {
      asked.push(url);
      const page = golden.pages[url] ?? LOST;
      return new Response(page.body, { status: page.status, headers: headersOf(page) });
    });
    wire.proxyPort = proxy === null ? undefined : PROXY_PORT;
    const urls: string[] = [];
    wire.answer = ({ at, headers, target }) => {
      const url = at === "proxy" ? target : `http://${headers.host}${target}`;
      urls.push(url);
      expect(headers).toMatchObject({ "user-agent": "provide-uterm/1.0", "accept-encoding": "identity" });
      const page = golden.pages[url] ?? LOST;
      return { status: page.status, headers: headersOf(page), body: page.body };
    };

    await browser.type(`${line}\r`);
    await vi.waitFor(() => expect(outputOf(browser)).toMatch(new RegExp(`${PROMPT.replaceAll("[", "\\[")}$`)));
    // The reference's row about a recording ends with the welcome, before the first frame.
    const said = output === BANNER + PROMPT ? `${CLEAR_SCREEN}hi${PROMPT}` : output;
    expect(outputOf(browser)).toBe(`${line}\r\n${said}`);
    const address = proxy === null ? "address" : "proxy";
    expect(wire.dialled.map((made, i) => ({ [address]: made.address, url: urls[i] }))).toEqual(dialled ?? []);
    expect(asked.length > 0).toBe(dialled === null);
    await server.runtimes.stopAll();
  });
});

describe("a request of the shell's by the guard", () => {
  const send = ushellSend(true, { resolve, dial: wire.dialler(false) });
  const made = (maxBytes: number) => ({
    ...{ method: "PATCH", url: "http://web.example/x", body: "text", maxBytes, timeoutS: 5 },
    signal: new AbortController().signal,
  });

  it("is the one that was asked for, and reads no more than is wanted", async () => {
    wire.answer = () => ({ body: "12345" });
    expect(await send?.(made(4))).toMatchObject({ status: 200, body: Buffer.from("1234"), more: true });
    expect(await send?.(made(5))).toMatchObject({ body: Buffer.from("12345"), more: false, location: undefined });
    expect(wire.arrived[0]).toMatchObject({ method: "PATCH", target: "/x", body: "text" });
  });

  it("says why there is no answer", async () => {
    wire.unreachable.add("93.184.215.14");
    await expect(send?.(made(4))).rejects.toThrow("refused by 93.184.215.14");
  });
});
