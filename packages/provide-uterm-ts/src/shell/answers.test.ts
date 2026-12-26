//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What `fetch` and `render` show of answers that the corpus has not. */

import { describe, expect, it } from "vitest";
import { fetchCommand } from "./fetch.ts";
import { render } from "./render.ts";
import type { Send } from "./web.ts";

const URL = "http://192.0.2.1/x";
const answering =
  (body: string | Uint8Array, status = 200): Send =>
  async () => ({
    status,
    location: undefined,
    body: typeof body === "string" ? new TextEncoder().encode(body) : body,
    more: false,
  });

describe("fetch", () => {
  it.each([
    [399, "32"],
    [400, "33"],
    [499, "33"],
    [500, "31"],
  ])("shows a status of %i in its color", async (status, color) => {
    const [shown] = await fetchCommand(URL, answering("", status));
    expect(shown).toContain(`\x1b[${color}mHTTP ${status}\x1b[0m`);
  });

  it("has to be told what to ask for, behind a method as well", async () => {
    const nothing = await fetchCommand("", answering(""));
    expect(nothing.join("")).toContain("usage: fetch");
    await expect(fetchCommand("-X", answering(""))).resolves.toEqual(nothing);
    await expect(fetchCommand("-X PUT", answering(""))).resolves.toEqual(nothing);
  });

  it("shows a mark of the byte order as it came", async () => {
    const [shown] = await fetchCommand(URL, answering("\ufeffhi"));
    expect(shown).toContain("\r\n\ufeffhi\r\n");
  });
});

describe("render", () => {
  /** Two pictures of one pixel, each shown for so many hundredths of a second. */
  const moving = (delay: number): Uint8Array => {
    const picture = [0x21, 0xf9, 4, 0, delay, 0, 0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0];
    const head = [...new TextEncoder().encode("GIF89a"), 1, 0, 1, 0, 0x80, 0, 0, 255, 0, 0, 0, 0, 255];
    return Uint8Array.from([...head, ...picture, ...picture, 0x3b]);
  };

  it("moves as fast as the picture says", async () => {
    await expect(render(`--cols 1 --rows 1 ${URL}`, answering(moving(50)))).resolves.toMatchObject({ fps: 2 });
  });

  it("shows the first of the pictures that say no speed", async () => {
    const shown = await render(`--cols 1 --rows 1 ${URL}`, answering(moving(0)));
    expect(shown).toEqual([expect.stringContaining("255")]);
  });
});
