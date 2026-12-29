//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Asking for a tunnel: what is sent, and what becomes of each answer. */

import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { freePort } from "../testing/free-port.ts";
import { ANSWER, tunnelServer } from "../testing/tunnel-server.ts";
import { createTunnel, shownOnTerminal } from "./register.ts";

const never = new AbortController().signal;

/** Ask `server` for a tunnel. */
function ask(server: string, more: { token?: string; localPort?: number } = {}, signal = never) {
  return createTunnel({ server, kind: "tcp", displayName: "n", userAgent: "ua/1", ...more }, signal);
}

describe("asking for a tunnel", () => {
  const spec = new URL("../../../../spec/tunnel_registration.json", import.meta.url);
  const cases: { body: string; padding: number; accept: boolean }[] = JSON.parse(readFileSync(spec, "utf8"));
  it("has every registration case", () => expect(cases).toHaveLength(9));
  it.each(cases)("checks the reply $body with $padding extra bytes", async ({ body, padding, accept }) => {
    const { url } = await tunnelServer({ body: body + " ".repeat(padding) });
    if (accept) {
      expect(await ask(url)).toMatchObject({ ws_endpoint: "/ws" });
    } else {
      await expect(ask(url)).rejects.toThrow("invalid tunnel response");
    }
  });

  it("says what it is for and who asks", async () => {
    const { url, asked } = await tunnelServer();
    expect(await ask(`${url}//`, { token: "secret", localPort: 80 })).toEqual(ANSWER);
    expect(asked[0]?.body).toEqual({ tunnel_type: "tcp", display_name: "n", local_port: 80 });
    expect(asked[0]?.headers).toMatchObject({
      authorization: "Bearer secret",
      "user-agent": "ua/1",
      "content-type": "application/json",
    });
    await ask(url, { token: "" });
    await ask(url);
    for (const { headers, body } of asked.slice(1)) {
      expect(headers).not.toHaveProperty("authorization");
      expect(body).not.toHaveProperty("local_port");
    }
  });

  it.each([
    "ftp://h",
    "h:80",
    "",
    "http://user@h",
    "http://:pw@h", // pragma: allowlist secret
    "http://h?a",
    "http://h#a",
  ])("asks no %j", async (server) => {
    await expect(ask(server)).rejects.toThrow(
      "--server must be an http:// or https:// URL without credentials, query or fragment",
    );
  });

  it("passes on what a refusal says, and nothing a terminal acts on", async () => {
    const { url } = await tunnelServer({ status: 403, body: `no\x1b]0;x\x07\n${"y".repeat(5000)}` });
    const error = (await ask(url).catch((failure) => failure)) as Error;
    expect(error.message).toMatch(/^tunnel creation failed \(HTTP 403\): no\]0;xy+$/);
    expect(error.message.length).toBe("tunnel creation failed (HTTP 403): ".length + 2048);
  });

  it("takes the token to no other server", async () => {
    const other = await tunnelServer();
    const { url } = await tunnelServer({ status: 307, headers: { location: `${other.url}/api/tunnels` }, body: "" });
    await expect(ask(url, { token: "secret" })).rejects.toThrow(/^tunnel creation failed \(HTTP 307\): $/);
    expect(other.asked).toEqual([]);
  });

  it.each(["", "[]", "null", "3", "{", " ".repeat(64 * 1024 + 1)])(
    "takes no answer that is no object",
    async (body) => {
      const { url } = await tunnelServer({ body });
      await expect(ask(url)).rejects.toThrow("invalid tunnel response");
    },
  );

  it("takes no answer that says nothing at all", async () => {
    const { url } = await tunnelServer({ status: 204, body: "" });
    await expect(ask(url)).rejects.toThrow("invalid tunnel response");
  });

  it("quotes nothing of a refusal that goes on and on", async () => {
    const { url } = await tunnelServer({ status: 500, body: "x".repeat(64 * 1024 + 1) });
    await expect(ask(url)).rejects.toThrow(/^tunnel creation failed \(HTTP 500\): $/);
  });

  it("says why there is no server, and stops when told to", async () => {
    await expect(ask(`http://127.0.0.1:${await freePort()}`)).rejects.toThrow(/^cannot reach server: .*ECONNREFUSED/);
    const { url, asked } = await tunnelServer("nothing");
    const stop = new AbortController();
    const asking = ask(url, {}, stop.signal);
    await expect.poll(() => asked.length).toBe(1);
    stop.abort();
    await expect(asking).rejects.toThrow(/^cannot reach server: /);
  });
});

it("shows the text of others without what a terminal acts on", () => {
  expect(shownOnTerminal("a\x00\x1b[31m\x7f\x9bb\r\nü")).toBe("a[31mbü");
});
