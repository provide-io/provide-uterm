//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A lease, and the workers and tunnels that come and go under it, as the reference has it. */

import { describe, expect, it, vi } from "vitest";
import type { WorkerTermState } from "../hub/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, converse, serve } from "../testing/served.ts";
import { as, HEADER_AUTH } from "../testing/sharing.ts";
import { type FakeSocket, joinBrowser, joinWorker, settled, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { decodeFrame, encodeControl } from "../tunnel/index.ts";
import { SessionHub } from "./session-hub.ts";

type Kind = "worker" | "tunnel";
type Item = unknown[];

interface Asked {
  ask: string;
  status?: number;
  error?: string | null;
  gets?: Item[];
  got: Item[];
}

interface Row {
  first: Kind;
  taken: "rest" | "browser";
  how: "still there" | "expired" | "gone" | "in between";
  then: Kind | null;
  says: string | null;
  first_got: Item[];
  then_got?: Item[];
  first_ended?: number | null;
  then_got_after_hello?: Item[];
  watcher_got?: Item[];
  mode: string;
  leased: boolean;
  pause?: Record<string, unknown>;
  asked: Asked[];
}

const { rows: ROWS } = loadGolden<{ rows: Row[] }>("workerlease_golden.json");

const ROOT = as("root", "admin");
const SESSION = {
  session_id: "s1",
  connector_type: "shell",
  owner: "root",
  visibility: "private",
  input_mode: "hijack",
};
const TOLD: ReadonlySet<unknown> = new Set(["worker_connected", "worker_disconnected"]);

/** What `socket` was sent since this was last asked, as the corpus has it. */
function got(socket: FakeSocket): Item[] {
  const items = socket.news().map((frame) => {
    switch (frame.type) {
      case "data":
        return ["text", frame.data];
      case "hijack_state":
        return ["hijack_state", frame.owner, frame.input_mode];
      case "error":
        return ["error", frame.message];
      default:
        return ["frame", frame.type, frame.action ?? null];
    }
  });
  const bytes = socket.bytes.splice(0);
  if (bytes.length > 0) {
    const { channel, payload } = decodeFrame(Uint8Array.from(bytes));
    items.push(["bytes", channel, new TextDecoder().decode(payload)]);
  }
  return items;
}

async function hello(kind: Kind, socket: FakeSocket, mode: string | null): Promise<void> {
  if (mode === null) {
    return;
  }
  await (kind === "tunnel"
    ? socket.type(encodeControl({ type: "open", input_mode: mode, tunnel_type: "terminal" }))
    : socket.say({ type: "worker_hello", input_mode: mode }));
}

describe("a lease and the connections that come and go under it", () => {
  it.each(ROWS)("$first, leased by $taken, $how, then $then that says $says", async (row) => {
    const server = serve([SESSION], HEADER_AUTH);
    const { hub } = server;
    const join = async (kind: Kind) => {
      const path = kind === "tunnel" ? "/tunnel/s1" : "/ws/worker/s1/term";
      const socket = await converse(server, path, { authorization: `Bearer ${WORKER_TOKEN}` });
      await settled();
      return socket as FakeSocket;
    };
    const first = await join(row.first);
    let stands = first;
    await hello(row.first, first, "hijack");
    const browser = (await converse(server, "/ws/browser/s1/term", ROOT)) as FakeSocket;
    await settled();
    got(first);
    let hijackId = "";
    let goOn = () => {};
    if (row.taken === "rest") {
      const answer = await ask(server, "POST", "/worker/s1/hijack/acquire", { owner: "me", lease_s: 60 }, ROOT);
      expect(answer.status).toBe(200);
      hijackId = answer.body.hijack_id;
    } else {
      if (row.how === "in between") {
        // The first has been told, and the lease is not the browser's yet.
        const cameIn = new Promise<void>((resolve) => {
          goOn = resolve;
        });
        const send = hub.sendWorker.bind(hub);
        vi.spyOn(hub, "sendWorker").mockImplementationOnce(async (...told) => {
          const sent = await send(...told);
          await cameIn;
          return sent;
        });
      }
      await browser.say({ type: "hijack_request" });
    }
    expect(got(first)).toEqual(row.first_got);
    browser.news();

    const state = must(hub.registry.get("s1"), "the worker") as WorkerTermState;
    if (row.how === "expired") {
      const past = hub.monotonic() - 1;
      if (state.hijackSession === undefined) {
        state.hijackOwnerExpiresAt = past;
      } else {
        state.hijackSession.leaseExpiresAt = past;
      }
    } else if (row.how === "gone") {
      await first.leave();
    }
    if (row.then !== null) {
      stands = await join(row.then);
      expect(hub.store.isHijacked(state)).toBe(row.how === "still there");
      goOn();
      await settled();
      const [pause] = stands.of("control");
      if (row.pause !== undefined) {
        const { ts, hijack_id = "", ...rest } = must(pause, "a pause");
        expect(rest).toEqual(row.pause);
        expect(ts).toBeTypeOf("number");
        expect(hijack_id).toBe(hijackId);
      }
      expect(got(stands)).toEqual(row.then_got);
      expect(first.closed?.code ?? null).toBe(row.first_ended);
      await hello(row.then, stands, row.says);
      expect(got(stands)).toEqual(row.then_got_after_hello);
      expect(got(browser).filter(([kind, type]) => kind === "hijack_state" || TOLD.has(type))).toEqual(row.watcher_got);
    }
    expect(state.inputMode).toBe(row.mode);
    expect(hub.store.isHijacked(state)).toBe(row.leased);

    const bodies: Record<string, unknown> = {
      heartbeat: { lease_s: 60 },
      send: { keys: "x" },
      acquire: { owner: "two" },
    };
    for (const { ask: what, status, error, gets, got: sent } of row.asked) {
      if (status !== undefined) {
        const path = what === "acquire" ? what : `${hijackId}/${what}`;
        const who = what === "acquire" ? as("two", "admin") : ROOT;
        const answer = await ask(server, "POST", `/worker/s1/hijack/${path}`, bodies[what] ?? {}, who);
        expect([answer.status, answer.body.error ?? null], what).toEqual([status, error]);
        browser.news();
      } else {
        await browser.say(what === "input" ? { type: "input", data: "x" } : { type: `hijack_${what}` });
        expect(got(browser), what).toEqual(gets);
      }
      await settled();
      expect(got(stands), what).toEqual(sent);
    }
    for (const socket of [browser, stands]) {
      await socket.leave();
    }
  });
});

describe("whoever takes a lease in the moment in which another worker comes", () => {
  /** Have `next` come while `first` is told to pause. */
  function another(first: FakeSocket, come: () => Promise<unknown>): void {
    const send = first.sendText.bind(first);
    vi.spyOn(first, "sendText").mockImplementationOnce(async (payload) => {
      await send(payload);
      await come();
    });
  }

  const actions = (socket: FakeSocket) => socket.of("control").map(({ action, owner }) => [action, owner]);

  it("has told the one that is there then, over REST", async () => {
    const hub = new SessionHub({ workerToken: WORKER_TOKEN });
    const first = await joinWorker(hub);
    let second = first;
    another(first, async () => {
      second = await joinWorker(hub);
    });
    const now = hub.monotonic();
    const asked = { owner: "me", leaseSeconds: 60, hijackId: "h", now };
    expect(await hub.lease.tryAcquireRest("w1", asked)).toEqual({ ok: true });
    expect(second).not.toBe(first);
    expect(actions(second)).toEqual([["pause", "me"]]);
    expect(second.of("control")[0]?.hijack_id).toBe("h");
    expect(hub.liveLease("w1", "h")).toBeDefined();
    await second.leave();
  });

  it("has it although that one is gone before it is told", async () => {
    const hub = new SessionHub({ workerToken: WORKER_TOKEN });
    const first = await joinWorker(hub);
    another(first, async () => {
      (await joinWorker(hub)).broken = true;
    });
    const asked = { owner: "me", leaseSeconds: 60, hijackId: "h", now: hub.monotonic() };
    expect(await hub.lease.tryAcquireRest("w1", asked)).toEqual({ ok: true });
    expect(hub.liveLease("w1", "h")).toBeDefined();
  });

  it("has told the one that is there then, from a browser", async () => {
    const hub = new SessionHub({ workerToken: WORKER_TOKEN });
    const first = await joinWorker(hub);
    const browser = await joinBrowser(hub);
    let second = first;
    another(first, async () => {
      second = await joinWorker(hub);
    });
    await browser.say({ type: "hijack_request" });
    await settled();
    expect(actions(second)).toEqual([["pause", "dashboard"]]);
    expect(browser.of("hijack_state").at(-1)?.owner).toBe("me");
    for (const socket of [browser, second]) {
      await socket.leave();
    }
  });

  it("gets none of a worker that has gone meanwhile", async () => {
    const hub = new SessionHub({ workerToken: WORKER_TOKEN });
    const first = await joinWorker(hub);
    const browser = await joinBrowser(hub);
    another(first, () => first.leave());
    const asked = { owner: "me", leaseSeconds: 60, hijackId: "h", now: hub.monotonic() };
    expect(await hub.lease.tryAcquireRest("w1", asked)).toEqual({ ok: false, reason: "no_worker" });
    expect(hub.registry.get("w1")?.hijackSession).toBeUndefined();
    await browser.leave();
  });

  it("keeps the lease although the newcomer cannot be told", async () => {
    const log = recording();
    const hub = new SessionHub({ workerToken: WORKER_TOKEN, logger: log.logger });
    const worker = { sendText: async () => undefined };
    hub.registerWorker("w1", worker, "hijack");
    const asked = { owner: "me", leaseSeconds: 60, hijackId: "h", now: hub.monotonic() };
    expect(await hub.lease.tryAcquireRest("w1", asked)).toEqual({ ok: true });
    const gone = {
      sendText: async () => {
        throw new Error("gone already");
      },
    };
    hub.registerWorker("w1", gone, "hijack");
    await settled();
    expect(hub.liveLease("w1", "h")).toBeDefined();
    expect(log.events("pause_worker_failed")).toEqual([{ worker_id: "w1", error: "gone already" }]);
  });
});
