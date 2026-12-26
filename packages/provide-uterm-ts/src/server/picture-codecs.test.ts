//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, describe, expect, it, vi } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
import { hostedConnectors } from "./connect/index.ts";
import { loadCodec } from "./picture-codecs.ts";

const { rows } = loadGolden<{ rows: { name: string; data: string }[] }>("photos_golden.json");

afterEach(() => {
  vi.doUnmock("node:fs/promises");
  vi.resetModules();
});

describe("the decoders of this server", () => {
  it("are compiled once", async () => {
    const [jpeg, webp] = [loadCodec("jpeg"), loadCodec("webp")];
    expect(await jpeg).toBeInstanceOf(WebAssembly.Module);
    expect(await webp).toBeInstanceOf(WebAssembly.Module);
    expect([loadCodec("jpeg"), loadCodec("webp")]).toEqual([jpeg, webp]);
    expect(await loadCodec("jpeg")).toBe(await jpeg);
    expect(await jpeg).not.toBe(await webp);
  });

  it("are looked for again after they could not be read", async () => {
    vi.resetModules();
    let isThere = false;
    vi.doMock("node:fs/promises", async (original) => {
      const files = await original<typeof import("node:fs/promises")>();
      return {
        ...files,
        readFile: (path: string) => (isThere ? files.readFile(path) : Promise.reject(new Error("busy"))),
      };
    });
    const { loadCodec: load } = await import("./picture-codecs.ts");
    await expect(load("webp")).rejects.toThrow("busy");
    isThere = true;
    expect(await load("webp")).toBeInstanceOf(WebAssembly.Module);
  });

  it.each(["JPEG, thinned 0", "WebP, RGBA"])("draw what `render` fetches in a session: %s", async (name) => {
    const body = Buffer.from(must(rows.find((row) => row.name === name)?.data, name), "base64");
    const send = async () => ({ status: 200, body, more: false });
    const connector = must(hostedConnectors({ warn: vi.fn() } as never).get("ushell"), "ushell")("one", "One", {
      send,
    });
    await connector.start();
    await connector.handleInput("render --cols 4 --rows 2 http://a.example/picture\r");
    let seen = "";
    await expect
      .poll(async () => {
        seen += (await connector.pollMessages()).map((one) => (one.type === "term" ? one.data : "")).join("");
        return seen;
      })
      .toContain("\x1b[38;2;");
    expect(seen).not.toContain("cannot decode");
    await connector.stop();
  });
});
