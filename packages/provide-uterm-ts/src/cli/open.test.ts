//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { bootstrapServer } from "../server/bootstrap.ts";
import { serveApp } from "../server/node-http.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  browserLaunchCommand,
  DEFAULT_OPEN_URL,
  openSystemBrowser,
  parseOpenArgs,
  readDevToken,
  requestLoginTicket,
  resolveDevTokenPath,
  runOpen,
  TicketHttpError,
  TicketValidationError,
} from "./open.ts";

describe("uterm open helpers", () => {
  it("resolves dev token path with explicit -> env -> default precedence", () => {
    expect(resolveDevTokenPath("/tmp/custom", { UTERM_DEV_TOKEN_PATH: "/tmp/env" })).toBe("/tmp/custom");
    expect(resolveDevTokenPath(undefined, { UTERM_DEV_TOKEN_PATH: "/tmp/env" })).toBe("/tmp/env");
    expect(resolveDevTokenPath(null, {})).toBe(join(homedir(), ".cache", "uterm", "dev_token"));
  });

  it("reads dev token from disk and returns undefined when missing or blank", () => {
    const dir = mkdtempSync(join(tmpdir(), "uterm-open-"));
    try {
      const tokenPath = join(dir, "dev_token");
      writeFileSync(tokenPath, "  secret-jwt \n");
      expect(readDevToken(tokenPath)).toBe("secret-jwt");

      writeFileSync(tokenPath, "   \n");
      expect(readDevToken(tokenPath)).toBeUndefined();

      expect(readDevToken(join(dir, "missing"))).toBeUndefined();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("selects platform browser launch commands and unrefs spawned process", () => {
    expect(browserLaunchCommand("http://127.0.0.1:8780/app/?ticket=abc", "darwin")).toEqual({
      command: "open",
      args: ["http://127.0.0.1:8780/app/?ticket=abc"],
    });
    expect(browserLaunchCommand("http://127.0.0.1:8780/app/?ticket=abc", "win32")).toEqual({
      command: "rundll32.exe",
      args: ["url.dll,FileProtocolHandler", "http://127.0.0.1:8780/app/?ticket=abc"],
    });
    expect(browserLaunchCommand("http://127.0.0.1:8780/app/?ticket=abc", "linux")).toEqual({
      command: "xdg-open",
      args: ["http://127.0.0.1:8780/app/?ticket=abc"],
    });

    const child = Object.assign(new EventEmitter(), { unref: vi.fn() });
    const fakeSpawn = vi.fn(() => child) as unknown as typeof spawn;
    openSystemBrowser("http://127.0.0.1:8780/app/?ticket=abc", fakeSpawn);
    expect(fakeSpawn).toHaveBeenCalledTimes(1);
    expect(child.unref).toHaveBeenCalledTimes(1);
    expect(child.emit("error", new Error("browser unavailable"))).toBe(true);
    expect(child.listenerCount("error")).toBe(0);
  });

  it("parses --url, --token, and --no-browser flags", () => {
    expect(parseOpenArgs([])).toEqual({ url: DEFAULT_OPEN_URL, token: undefined, noBrowser: false });
    expect(parseOpenArgs(["--url", "http://localhost:9000", "--token", "tok", "--no-browser"])).toEqual({
      url: "http://localhost:9000",
      token: "tok",
      noBrowser: true,
    });
    expect(parseOpenArgs(["--url=http://[::1]:8780", "--token=abc"])).toEqual({
      url: "http://[::1]:8780",
      token: "abc",
      noBrowser: false,
    });

    expect(() => parseOpenArgs(["--url"])).toThrow("missing value for --url");
    expect(() => parseOpenArgs(["--token"])).toThrow("missing value for --token");
    expect(() => parseOpenArgs(["--wat"])).toThrow("unknown argument: --wat");
  });
});

describe("requestLoginTicket and runOpen", () => {
  it("rejects non-loopback, non-http, and malformed URLs", async () => {
    await expect(requestLoginTicket("https://example.com", "tok")).rejects.toBeInstanceOf(TicketValidationError);
    await expect(requestLoginTicket("ftp://127.0.0.1:8780", "tok")).rejects.toBeInstanceOf(TicketValidationError);
    await expect(requestLoginTicket("not-a-url", "tok")).rejects.toBeInstanceOf(TicketValidationError);
  });

  const cases = loadGolden<{ invalid_bases: string[]; invalid_paths: string[] }>("open_golden.json");
  it.each(cases.invalid_bases)("refuses base %j before minting", async (base) => {
    const send = vi.fn(async () => Response.json({ url: "/app/" }));
    await expect(requestLoginTicket(base, "tok", send)).rejects.toBeInstanceOf(TicketValidationError);
    expect(send).not.toHaveBeenCalled();
  });
  it.each([...cases.invalid_paths, `/${"a".repeat(4096)}`])("refuses invalid ticket paths", async (url) => {
    await expect(
      requestLoginTicket(DEFAULT_OPEN_URL, "tok", async () => Response.json({ url })),
    ).rejects.toBeInstanceOf(TicketValidationError);
  });
  it("does not follow redirects or repeat server responses", async () => {
    const result = await runOpen(["--token", "tok"], {
      fetch: async (_, init) => {
        expect(init?.redirect).toBe("manual");
        return new Response("private", { status: 302 });
      },
    });
    expect(result.stderr).toContain("HTTP 302");
    expect(result.stderr).not.toContain("private");
  });
  it("handles HTTP errors and missing ticket url in server response", async () => {
    const failFetch: typeof fetch = async () => new Response("unauthorized", { status: 401 });
    await expect(requestLoginTicket("http://127.0.0.1:8780", "tok", failFetch)).rejects.toEqual(
      new TicketHttpError(401),
    );

    const unreadableFailFetch: typeof fetch = async () =>
      ({
        ok: false,
        status: 500,
        text: async () => {
          throw new Error("stream error");
        },
      }) as unknown as Response;
    await expect(requestLoginTicket("http://127.0.0.1:8780", "tok", unreadableFailFetch)).rejects.toEqual(
      new TicketHttpError(500),
    );

    const missingUrlFetch: typeof fetch = async () => Response.json({ ticket: "abc" });
    await expect(requestLoginTicket("http://127.0.0.1:8780", "tok", missingUrlFetch)).rejects.toThrow(
      "server response missing ticket url",
    );
  });

  it.each([
    [null, "server response missing ticket url"],
    ["not json", "invalid ticket response"],
    [new Uint8Array([0xff]), "invalid ticket response"],
  ] as const)("does not launch a browser for an unusable ticket response %s", async (body, message) => {
    const openBrowser = vi.fn();
    const result = await runOpen(["--token", "fixture"], { fetch: async () => new Response(body), openBrowser });
    expect(result).toEqual({ exitCode: 1, stdout: "", stderr: `error: ${message}\n` });
    expect(openBrowser).not.toHaveBeenCalled();
  });

  it("reports missing token, bad args, validation, HTTP, and network errors cleanly", async () => {
    const badArgs = await runOpen(["--unknown"]);
    expect(badArgs.exitCode).toBe(2);
    expect(badArgs.stderr).toContain("unknown argument");

    const noToken = await runOpen([], { readDevToken: () => undefined });
    expect(noToken.exitCode).toBe(1);
    expect(noToken.stderr).toContain("no dev token found");

    const nonLoopback = await runOpen(["--url", "https://example.com", "--token", "tok"]);
    expect(nonLoopback.exitCode).toBe(1);
    expect(nonLoopback.stderr).toContain("only supports loopback");

    const httpFail = await runOpen(["--token", "tok"], {
      fetch: async () => new Response("denied", { status: 403 }),
    });
    expect(httpFail.exitCode).toBe(1);
    expect(httpFail.stderr).toContain("HTTP 403");

    const netFail = await runOpen(["--token", "tok"], {
      fetch: async () => {
        throw new Error("ECONNREFUSED");
      },
    });
    expect(netFail.exitCode).toBe(1);
    expect(netFail.stderr).toContain("cannot reach server");
    expect(netFail.stderr).not.toContain("ECONNREFUSED");

    const stringThrow = await runOpen(["--token", "tok"], {
      fetch: async () => {
        throw "offline";
      },
    });
    expect(stringThrow.exitCode).toBe(1);
    expect(stringThrow.stderr).not.toContain("offline");
  });

  it("mints a ticket against a live loopback server and respects --no-browser", async () => {
    const { app, token } = bootstrapServer();
    const running = await serveApp(app, { host: "127.0.0.1", port: 0 });
    try {
      const opened: string[] = [];
      const resNoBrowser = await runOpen(["--url", running.baseUrl, "--token", token, "--no-browser"], {
        openBrowser: (url) => opened.push(url),
      });
      expect(resNoBrowser.exitCode).toBe(0);
      expect(resNoBrowser.stdout.trim()).toMatch(new RegExp(`^${running.baseUrl}/app/\\?ticket=[A-Za-z0-9_-]{43}$`));
      expect(opened).toEqual([]);

      const resWithBrowser = await runOpen(["--url", `${running.baseUrl}/`], {
        readDevToken: () => token,
        openBrowser: (url) => opened.push(url),
      });
      expect(resWithBrowser.exitCode).toBe(0);
      expect(opened).toHaveLength(1);
      expect(opened[0]).toBe(resWithBrowser.stdout.trim());
    } finally {
      await running.close();
    }
  });
});
