//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is kept of a session's output, by the corpora of the hosted server's redaction. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MAX_EVENT_DATA_CHARS } from "../defaults/defaults.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { encodeFrame } from "../tunnel/protocol.ts";

const { default: TEXTS } = loadGolden<{ default: { input: string; output: string }[] }>("stream_redaction_golden.json");
const { tunnel_data: TUNNELLED, event_chars: CHARS_OF_THE_CORPUS } = loadGolden<{
  event_chars: number;
  tunnel_data: { name: string; frames: { channel: number; flags: number; hex: string }[]; kept: string }[];
}>("workerframes_golden.json");

const HOOK = "https://hooks.example.test/in";
const SECRET = "password=hunter2"; // pragma: allowlist secret
const MASKED = "[PASSWORD_REDACTED]";

/** The events that were posted to a webhook. */
let posted: Array<{ type: string; data: Record<string, unknown> }>;

beforeEach(async () => {
  await stubWorkerd();
  posted = [];
  const provider = globalThis.fetch;
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (init?.method !== "POST") {
      return await provider(url);
    }
    posted.push(JSON.parse(String(init.body)).event);
    return new Response(null, { status: 204 });
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
});

/** A session with a worker, a webhook and somebody who watches. */
async function running() {
  const app = new Deployment();
  app.register({ owner: "ann", visibility: "public" });
  const token = await tokenFor("ann", ["viewer"]);
  await app.ask("/api/sessions/s1/webhooks", { method: "POST", token, body: { url: HOOK } });
  const worker = await app.worker();
  const browser = await app.browser();
  browser.take();
  posted = [];
  const read = async (path: string): Promise<string> =>
    await (await app.ask(`/api/sessions/s1/${path}`, { token })).text();
  return { app, worker, browser, read };
}

const kept = (app: Deployment, type: string): Record<string, unknown>[] =>
  app.store.listEventsSince("s1", 0, 100).flatMap((event) => (event.type === type ? [event.data as object] : [])) as [];

const shownTo = (browser: FakeSocket, type: string) => browser.take().filter((frame) => frame.type === type);

describe("what is kept of a session's output", () => {
  it.each(TEXTS)("is without the secrets that the reference takes out: $input", async ({ input, output }) => {
    const { app, worker, browser } = await running();
    await app.say(worker, {
      type: "snapshot",
      screen: input,
      prompt_detected: { matched: [input] },
      cols: 80,
      rows: 25,
    });
    await app.say(worker, { type: "analysis", formatted: input });
    const [screen] = kept(app, "snapshot");
    expect(screen).toMatchObject({ screen: output, prompt_detected: { matched: [output] } });
    expect(kept(app, "analysis")).toMatchObject([{ formatted: output }]);
    expect(posted.map(({ data }) => data)).toEqual([screen, ...kept(app, "analysis")]);
    // Whoever watches sees the terminal as it is, now and when they come later.
    expect(shownTo(browser, "snapshot")).toMatchObject([{ screen: input, prompt_detected: { matched: [input] } }]);
    expect(shownTo(await app.browser(), "snapshot")).toMatchObject([{ screen: input }]);
    if (input !== "") {
      await app.say(worker, input);
      expect(kept(app, "term")).toMatchObject([{ data: output }]);
      expect(shownTo(browser, "term")).toEqual([{ type: "term", data: input }]);
    }
  });

  it.each(TUNNELLED)("is of a tunnel as in the reference: $name", async ({ frames, kept: wanted }) => {
    const app = new Deployment();
    const agent = await app.connect("/tunnel/s1", { token: WORKER_TOKEN });
    for (const { channel, flags, hex } of frames) {
      await app.say(agent, Uint8Array.from(encodeFrame(channel, Buffer.from(hex, "hex"), flags)).buffer);
    }
    await app.hangUp(agent);
    // The hub of the corpus keeps less of an event than anybody's does.
    const texts = kept(app, "term").map(({ data }) => Array.from(String(data)).slice(0, CHARS_OF_THE_CORPUS).join(""));
    expect(texts.join("")).toBe(wanted);
  });

  it("is cut after its secrets are gone, and never in the middle of a character", async () => {
    const { app, worker, browser } = await running();
    const lead = " ".repeat(MAX_EVENT_DATA_CHARS - "password=hun".length);
    const said = [
      `${lead}${SECRET} and more`,
      "\u{1f600}".repeat(MAX_EVENT_DATA_CHARS + 1),
      "a".repeat(MAX_EVENT_DATA_CHARS),
    ];
    for (const text of said) {
      await app.say(worker, text);
    }
    const wanted = [
      `${lead}${MASKED}`.slice(0, MAX_EVENT_DATA_CHARS),
      "\u{1f600}".repeat(MAX_EVENT_DATA_CHARS),
      "a".repeat(MAX_EVENT_DATA_CHARS),
    ];
    expect(kept(app, "term").map(({ data }) => data)).toEqual(wanted);
    expect(posted.map(({ data }) => data.data)).toEqual(wanted);
    expect(shownTo(browser, "term").map(({ data }) => data)).toEqual(said);
  });

  it("is the same for whoever reads it, and as it is after a sleep", async () => {
    const { app, worker, read } = await running();
    await app.say(worker, `${SECRET} `);
    await app.say(worker, { type: "snapshot", screen: SECRET, cols: 80, rows: 25 });
    app.evict();
    for (const path of ["events", "events/watch", "recording/entries", "recording/download"]) {
      const text = await read(path);
      expect([path, text.includes(MASKED), text.includes(SECRET)]).toEqual([path, true, false]);
    }
  });
});
