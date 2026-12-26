//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A lease, and the workers and tunnels that come and go under it, by the corpus `workerlease`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { encodeControl, encodeFrame } from "../tunnel/protocol.ts";

type Kind = "worker" | "tunnel";
interface Row {
  first: Kind;
  taken: "rest" | "browser";
  how: string;
  then: Kind | null;
  says: string | null;
  first_got: unknown[][];
  first_ended?: number | null;
  then_got?: unknown[][];
  mode: string;
  leased: boolean;
  asked: Array<{ ask: string; status?: number; error?: string | null; gets?: unknown[][]; got: unknown[][] }>;
}

const { rows } = loadGolden<{ rows: Row[] }>("workerlease_golden.json");
/** A lease that was over, or whose worker was gone, is another test's. */
const STANDING = rows.filter(({ how }) => how === "still there").map((row, index) => ({ index, ...row }));
const SKEW_S = 3600;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date", "performance"] });
  await stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const PATHS = { worker: "/ws/worker/s1/term", tunnel: "/tunnel/s1" };
const join = async (app: Deployment, kind: Kind) => await app.connect(PATHS[kind], { token: WORKER_TOKEN });

/** What a connection was sent of what is about a lease, or typed. */
function sentTo(socket: FakeSocket, kind: Kind): unknown[] {
  if (kind === "tunnel") {
    return socket.bytes.splice(0);
  }
  return socket.take().flatMap(({ type, action, data }) => {
    if (type === "control" && !String(action).startsWith("flow_")) {
      return [action];
    }
    return type === "term" ? [data] : [];
  });
}

/** The same as the corpus has it. */
const wanted = (got: unknown[][] = []): unknown[] =>
  got.flatMap(([how, what, more]) => {
    if (how === "bytes") {
      return [Buffer.from(encodeFrame(what as number, Buffer.from(String(more))))];
    }
    return how === "text" ? [what] : more === null ? [] : [more];
  });

/** Say in which mode input is, as a worker or as the agent of a tunnel. */
async function greet(app: Deployment, socket: FakeSocket, kind: Kind, mode: string): Promise<void> {
  const hello = { type: "worker_hello", input_mode: mode, protocol_version: 1 };
  if (kind === "worker") {
    await app.say(socket, hello);
  } else {
    const bytes = encodeControl(hello);
    await app.say(socket, bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer);
  }
}

describe("a lease", () => {
  it.each(STANDING)("is as in the reference: $index, $first, by $taken, then $then that says $says", async (row) => {
    const app = new Deployment();
    const token = await tokenFor("root", ["admin"], { exp: Date.now() / 1000 + SKEW_S });
    const first = await join(app, row.first);
    const browser = await app.connect("/ws/browser/s1/term", { token });
    sentTo(first, row.first);
    let id = "";
    const request = async (verb: string) =>
      await app.ask(`/worker/s1/hijack/${verb === "acquire" ? verb : `${id}/${verb}`}`, {
        ...{ method: "POST", token, body: { owner: verb === "acquire" && id !== "" ? "two" : "me", keys: "x" } },
      });
    if (row.taken === "rest") {
      id = ((await (await request("acquire")).json()) as { hijack_id: string }).hijack_id;
    } else {
      await app.say(browser, { type: "hijack_request" });
      id = "no lease of a browser";
    }
    expect(sentTo(first, row.first)).toEqual(wanted(row.first_got));

    let [there, kind] = [first, row.first];
    if (row.then !== null) {
      there = await join(app, row.then);
      kind = row.then;
      expect(first.closed.map(({ code }) => code)).toEqual([row.first_ended]);
      expect(sentTo(there, kind)).toEqual(wanted(row.then_got));
      if (row.says !== null) {
        await greet(app, there, kind, row.says);
        expect(sentTo(there, kind)).toEqual([]);
      }
    }
    const state = (await (await app.ask("/api/sessions/s1", { token })).json()) as Record<string, unknown>;
    expect([state.input_mode, state.hijacked]).toEqual([row.mode, row.leased]);

    browser.take();
    for (const { ask, status, error, gets, got } of row.asked) {
      if (status === undefined) {
        await app.say(browser, ask === "input" ? "x" : { type: `hijack_${ask}` });
        const refusals = browser.take().flatMap(({ type, message }) => (type === "error" ? [message] : []));
        expect([ask, refusals]).toEqual([
          ask,
          (gets ?? []).flatMap(([type, message]) => (type === "error" ? [message] : [])),
        ]);
      } else {
        const response = await request(ask);
        expect([ask, response.status]).toEqual([ask, status]);
        if (error === "a tunnel cannot be stepped") {
          expect(await response.json()).toEqual({ error });
        }
      }
      expect([ask, sentTo(there, kind)]).toEqual([ask, wanted(got)]);
    }
  });
});
