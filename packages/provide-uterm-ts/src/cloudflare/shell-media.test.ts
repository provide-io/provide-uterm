//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the shell of a Worker takes for pictures and recordings. */

import { describe, expect, it, vi } from "vitest";
import { MAX_DOWNLOAD_BYTES, type WebRequest } from "../shell/web.ts";
import { loadDecoder, reading, SHELL_DOWNLOAD_BYTES } from "./shell-media.ts";

vi.mock("@jsquash/jpeg/codec/dec/mozjpeg_dec.wasm", () => ({ default: "for JPEG" }));
vi.mock("@jsquash/webp/codec/dec/webp_dec.wasm", () => ({ default: "for WebP" }));

describe("an answer from the web", () => {
  const asked: number[] = [];
  /** Ask for the first bytes of something longer. */
  const ask = (maxBytes: number, more = true) =>
    reading(async (request) => {
      asked.push(request.maxBytes);
      expect(request.url).toBe("http://web.example/");
      return { status: 200, body: new Uint8Array(1), more };
    })({ url: "http://web.example/", maxBytes } as WebRequest);

  it("is read as far as was asked for, or as there is room", async () => {
    expect(await ask(100)).toEqual({ status: 200, body: new Uint8Array(1), more: true });
    expect(await ask(SHELL_DOWNLOAD_BYTES)).toMatchObject({ more: true });
    expect(await ask(MAX_DOWNLOAD_BYTES, false)).toMatchObject({ more: false });
    await expect(ask(MAX_DOWNLOAD_BYTES)).rejects.toThrow("longer than 8 MiB, which is what a Worker reads");
    expect(asked).toEqual([100, SHELL_DOWNLOAD_BYTES, SHELL_DOWNLOAD_BYTES, SHELL_DOWNLOAD_BYTES]);
  });
});

it("has a decoder for each of the formats that need one", async () => {
  expect(await loadDecoder("jpeg")).toBe("for JPEG");
  expect(await loadDecoder("webp")).toBe("for WebP");
});
