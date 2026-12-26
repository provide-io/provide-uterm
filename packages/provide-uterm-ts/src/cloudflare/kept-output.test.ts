//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is kept of a session's output, by the corpora of the hosted server's redaction. */

import { createHash } from "node:crypto";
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

const { rows: LONG_ONES } = loadGolden<{
  rows: { name: string; input: [string, number][]; chars: number; end: string; sha256: string }[];
}>("cfkept_golden.json");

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
  const token = await tokenFor("ann", ["operator"]);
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

  /** What is kept of something printed, of which more is there than is looked through. */
  async function keptOfPrinted(text: string): Promise<string> {
    const { app, worker } = await running();
    await app.say(worker, text);
    return String(kept(app, "term")[0]?.data);
  }

  const BEGIN = "-----BEGIN RSA PRIVATE KEY-----"; // pragma: allowlist secret
  const KEY = `${BEGIN}\n${`${"k".repeat(64)}\n`.repeat(25)}-----END RSA PRIVATE KEY-----\n`;
  const JWT = `eyJ${"a".repeat(997)}.eyJ${"b".repeat(997)}.${"c".repeat(1000)}`;

  it.each([
    ["words", `${JWT} `, "[JWT_REDACTED] "],
    ["lines", `${JWT}\n`, "[JWT_REDACTED]\n"],
    ["private keys", KEY, "[PRIVATE_KEY_REDACTED]\n"],
  ])("has no half of a secret either, of many %s", async (_name, secret, marker) => {
    const text = await keptOfPrinted(secret.repeat(40));
    expect(text.replaceAll(marker, "").trimEnd()).toMatch(/^(\[PRIVATE_KEY_REDACTED\])?$/);
    expect(text.split("REDACTED").length).toBeGreaterThan(5);
  });

  // Each is one character short of what its rule knows it by.
  const HALVES: [string, string][] = [
    ["key id of AWS", `AKIA${"A".repeat(15)}`],
    ["secret of AWS", `aws_secret_access_key=${"A".repeat(39)}`], // pragma: allowlist secret
    ["token of GitHub", `ghp_${"a".repeat(35)}`],
    ["token of Slack", `xoxb-1-1-${"a".repeat(19)}`], // pragma: allowlist secret
    ["JWT", "eyJh.eyJi."],
    ["bearer", "authorization:bearer"],
    ["key of an API", "api_key=abcde"], // pragma: allowlist secret
    ["token", "token=a!b]c.d"], // pragma: allowlist secret
  ];
  /** A secret of some length that becomes short. */
  const long = (length: number) => `eyJh.eyJ${"i".repeat(length - 10)}.k`;
  /** Text without a blank that ends as it is said to where the look through it does, and has more after that. */
  const upTo = (end: string, separator: string) => {
    const room = 2 * MAX_EVENT_DATA_CHARS - end.length;
    const count = Math.floor(room / 200);
    const first = long(200 + (room % 200) - separator.length);
    return `${first}${separator}${`${long(200 - separator.length)}${separator}`.repeat(count - 1)}${end}`;
  };

  it.each(HALVES)("has no half of a %s of a text without blanks", async (_name, half) => {
    for (const separator of [",", ";", "&", "|"]) {
      const text = await keptOfPrinted(`${upTo(half, separator)}${"z".repeat(300)}`);
      const count = Math.floor((2 * MAX_EVENT_DATA_CHARS - half.length) / 200);
      const wanted = `[JWT_REDACTED]${separator}`.repeat(count);
      expect(text).toBe(separator === "|" ? wanted.slice(0, -1) : wanted);
    }
  });

  it.each(LONG_ONES)("is of a long text as in the reference: $name", async ({ input, chars, end, sha256 }) => {
    const text = await keptOfPrinted(input.map(([piece, times]) => piece.repeat(times)).join(""));
    const characters = Array.from(text);
    expect([characters.length, characters.slice(-Array.from(end).length).join("")]).toEqual([chars, end]);
    expect(createHash("sha256").update(text).digest("hex")).toBe(sha256);
  });

  it("has nothing of a word that is cut, if there is no end before it", async () => {
    const text = `${"a".repeat(8000)}|${long(8000)}|${"b".repeat(1000)}`;
    expect(await keptOfPrinted(text)).toBe(`${"a".repeat(8000)}|[JWT_REDACTED]`);
    const start = `x${"\u{1f600}".repeat(100)}`;
    expect(await keptOfPrinted(start + BEGIN + "k".repeat(20_000))).toBe(`${start}[PRIVATE_KEY_REDACTED]`);
  });

  it("loses nothing of a text without blanks that becomes longer", async () => {
    const ids = `AKIA${"A".repeat(16)}|`.repeat(1000); // pragma: allowlist secret
    const wanted = "[AWS_ACCESS_KEY_REDACTED]|".repeat(1000).slice(0, MAX_EVENT_DATA_CHARS);
    expect(await keptOfPrinted(ids)).toBe(wanted);
  });

  it("is looked through for twice as much as is kept", async () => {
    const most = 2 * MAX_EVENT_DATA_CHARS;
    const secret = "password=x"; // pragma: allowlist secret
    // So much becomes shorter before it that what stands at the end is kept.
    const long = `password=${"x".repeat(100)} `; // pragma: allowlist secret
    const start = long.repeat(100);
    const fill = (length: number, end: string) => start + "-".repeat(length - start.length - end.length) + end;
    // All of it is there, so its last word is a whole one.
    expect(await keptOfPrinted(fill(most, " complete"))).toMatch(/- complete$/);
    expect(await keptOfPrinted(fill(most, ` ${secret}`))).toMatch(/- \[PASSWORD_REDACTED\]$/);
    // One more, and the last word may be half of one.
    expect(await keptOfPrinted(`${fill(most, " token=half")}s`)).toMatch(/- $/);
    expect(await keptOfPrinted(`${fill(most, " token=half").replaceAll("-", "\u{1f600}")}s`)).toMatch(/\u{1f600} $/u);
  });

  it("goes no further than that, though what is there became short", async () => {
    const long = `password=${"x".repeat(100)} `; // pragma: allowlist secret
    const [start, short] = [long.repeat(100), `${MASKED} `.repeat(100)];
    const words = "ab ".repeat(20_000);
    const left = 2 * MAX_EVENT_DATA_CHARS - start.length;
    expect(await keptOfPrinted(start + words)).toBe(short + words.slice(0, left - (left % 3)));
    expect(await keptOfPrinted(start + "c".repeat(100_000))).toBe(short);
  });

  it("is a word that has no end within that, as far as it is kept", async () => {
    const lead = "a ";
    expect(await keptOfPrinted(lead + "b".repeat(100_000))).toBe(lead + "b".repeat(MAX_EVENT_DATA_CHARS - lead.length));
    const word = `${"b".repeat(MAX_EVENT_DATA_CHARS - 1)} `;
    expect(await keptOfPrinted(word + "c".repeat(100_000))).toBe(word);
    expect(await keptOfPrinted(`b${word}${"c".repeat(100_000)}`)).toBe(`b${word}`.slice(0, MAX_EVENT_DATA_CHARS));
  });

  it("costs nothing for what is not kept", async () => {
    const before = process.cpuUsage().user;
    await keptOfPrinted("-----BEGIN PRIVATE KEY-----".repeat(37_000)); // pragma: allowlist secret
    expect(process.cpuUsage().user - before).toBeLessThan(5_000_000);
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
