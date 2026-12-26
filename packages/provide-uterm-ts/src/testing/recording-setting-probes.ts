//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the settings about recordings do, and how a session is told of. */

import { readdirSync } from "node:fs";
import { encodeTerminalData } from "../control-channel/index.ts";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import { deepMerge } from "../serverconfig/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";

type Document = Record<string, unknown>;
type Question = (server: BootstrappedServer) => unknown;

const RECORDED = { recording: { enabled_by_default: true, store_type: "memory", flush_batch_size: 1 } };

/** What a server is given, over what every one here is. */
export const over = (...documents: Document[]): Document => documents.reduce((whole, one) => deepMerge(whole, one), {});

/** One session with this beside its name. */
export const session = (fields: Document): Document => ({ sessions: [{ session_id: "one", ...fields }] });

/** What a session is reported as, once it had its chance to start. */
export const reported =
  (field: string, sessionId = "one"): Question =>
  async (server) => {
    await server.runtimes.startAutoStart();
    return (server.registry.status(sessionId) as unknown as Document | undefined)?.[field];
  };

/** What a running session's recording holds, `typed` having been typed into it `waitMs` ago. */
const recorded =
  (of: (events: string[], text: string) => unknown, typed = "ls\r", waitMs = 0): Question =>
  async ({ hub, runtimes }) => {
    await runtimes.startAutoStart();
    await hub.registry.get("one")?.workerWs?.sendText(encodeTerminalData(typed));
    await new Promise((resolve) => setTimeout(resolve, waitMs));
    const entries = await runtimes.recordingStore.getEntries("one");
    return of(
      entries.map(({ event }) => String(event)),
      JSON.stringify(entries),
    );
  };

/** The probes, two of which record into `directories`. */
export const recordingProbes = (directories: readonly [string, string]): Record<string, () => AuthProbe> => ({
  "recording.enabled_by_default": () => ({
    given: over(session({}), { recording: { store_type: "memory" } }),
    set: { recording: { enabled_by_default: true } },
    ask: reported("recording_enabled"),
    answers: [false, true],
  }),
  "recording.directory": () => ({
    given: over(session({}), { recording: { enabled_by_default: true, directory: directories[0] } }),
    set: { recording: { directory: directories[1] } },
    ask: async ({ runtimes }) => {
      await runtimes.startAutoStart();
      await runtimes.stopAll();
      return readdirSync(directories[1]);
    },
    answers: [[], ["one.jsonl"]],
  }),
  "recording.store_type": () => ({
    set: { recording: { store_type: "memory" } },
    ask: ({ runtimes }) => runtimes.recordingStore.constructor.name,
    answers: ["LocalFileRecordingStore", "InMemoryRecordingStore"],
  }),
  "recording.max_bytes": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { max_bytes: 1 } },
    ask: recorded((events) => events.includes("send")),
    answers: [true, false],
  }),
  "recording.control_channel_mode": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { control_channel_mode: "wire" } },
    ask: recorded((events) =>
      events.some((event) => !["log_start", "runtime_started", "read", "send"].includes(event)),
    ),
    answers: [false, true],
  }),
  "recording.redact_sensitive": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { redact_sensitive: false } },
    ask: recorded((_events, text) => text.includes("hunter2"), "password=hunter2\r"),
    answers: [false, true],
  }),
  "recording.flush_batch_size": () => ({
    given: over(session({}), RECORDED, { recording: { flush_batch_size: 100 } }),
    set: { recording: { flush_batch_size: 1 } },
    ask: recorded((events) => events.includes("send")),
    answers: [false, true],
  }),
  "recording.flush_interval_s": () => ({
    given: over(session({}), RECORDED, { recording: { flush_batch_size: 100 } }),
    set: { recording: { flush_interval_s: 0.02 } },
    ask: recorded((events) => events.includes("send"), "ls\r", 200),
    answers: [false, true],
  }),
});
