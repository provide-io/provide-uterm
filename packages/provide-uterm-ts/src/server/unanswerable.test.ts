//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Reads that are in order, of a session that cannot be read now. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, serve } from "../testing/served.ts";
import { MAX_WATCHERS_PER_WORKER } from "./event-subscription.ts";
import { matchesShape } from "./route-binding.ts";

const { unanswerable } = loadGolden<{
  unanswerable: {
    state: "plain" | "policy fails" | "watched by all";
    method: string;
    path: string;
    body: string | null;
    status: number;
    detail: string | null;
  }[];
}>("security_requests_golden.json");

const isServed = ({ method, path }: { method: string; path: string }) =>
  serve([]).app.routes.some((one) => one.method === method && matchesShape(path.split("?")[0] as string, one.template));

describe("a read that cannot be answered now", () => {
  it.each(unanswerable.filter(isServed))(
    "$state: $method $path",
    async ({ state, method, path, body, status, detail }) => {
      const { logger, events, lines } = recording();
      const privateDetail = "private output policy failure";
      let fails = false;
      const server = serve(
        [{ session_id: "s1", input_mode: "hijack" }],
        {},
        {
          logger,
          outputPolicy: async () => {
            if (fails) {
              throw new Error(privateDetail);
            }
            return [];
          },
        },
      );
      server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
      await server.hub.commitSnapshotEvent("s1", { type: "snapshot", screen: "$ ", ts: 1 });
      const { body: lease } = await ask(server, "POST", "/worker/s1/hijack/acquire", { owner: "o", lease_s: 60 });
      if (state === "watched by all") {
        for (let count = 0; count < MAX_WATCHERS_PER_WORKER; count += 1) {
          server.hub.events.watch("s1", { onEvent: () => undefined, onClosed: () => undefined });
        }
      }
      fails = state === "policy fails";
      const answer = await ask(server, method, path.replace("{lease}", lease.hijack_id), body ?? undefined);
      expect([answer.status, answer.body.detail ?? null]).toEqual([status, detail]);
      expect(events("output_policy_failed")).toEqual(fails ? [{ worker_id: "s1", error: "Error" }] : []);
      expect(JSON.stringify([answer.body, lines])).not.toContain(privateDetail);
    },
  );
});
