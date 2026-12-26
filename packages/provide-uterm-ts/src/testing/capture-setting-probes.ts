//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the settings about logins and their capture do. */

import { existsSync, readdirSync, rmSync, statSync } from "node:fs";
import { basename, join } from "node:path";
import { expect, vi } from "vitest";
import { CHANNEL_STDOUT } from "../pty/capture.ts";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { captureFrame, produce } from "./capture-peer.ts";
import { session } from "./recording-setting-probes.ts";
import { type Answer, ask } from "./served.ts";
import { CAROL, HEADER_AUTH } from "./sharing.ts";

const LOGIN = "pam-ann-capture-7-12";

/** Have a login begin that is captured. */
async function beginLogin(server: BootstrappedServer, folder: string, name = "login.sock"): Promise<string> {
  const socket_path = join(folder, name);
  const body = { session_id: LOGIN, connector_type: "pty_capture", connector_config: { socket_path } };
  await ask(server, "POST", "/api/sessions", body, CAROL);
  await server.runtimes.start(LOGIN);
  return socket_path;
}

/** What is left of a login that printed thirty lines. */
async function endedLogin(server: BootstrappedServer, folder: string): Promise<Answer> {
  const text = Array.from({ length: 30 }, (_, i) => `row ${i}`).join("\n");
  await produce(await beginLogin(server, folder), captureFrame(CHANNEL_STDOUT, text));
  await vi.waitFor(async () => {
    await server.hub.polling.waitForSnapshot(LOGIN, 100);
    expect((await server.hub.getLastSnapshot(LOGIN))?.screen).toContain("row 29");
  }, 10_000);
  await ask(server, "DELETE", `/api/sessions/${LOGIN}`, undefined, CAROL);
  return ask(server, "GET", `/api/previous-sessions/${LOGIN}`, undefined, CAROL);
}

/** The probes, which keep what they have to in `folder`. */
export const captureProbes = (folder: string): Record<string, () => AuthProbe> => ({
  "session_persistence.persist_capture": () => {
    const state_dir = join(folder, "persisted");
    return {
      given: { auth: HEADER_AUTH.auth, session_persistence: { state_dir } },
      set: { session_persistence: { persist_capture: true } },
      ask: async (server) => {
        await beginLogin(server, folder);
        return readdirSync(folder).includes("persisted") && readdirSync(join(state_dir, "live")).length;
      },
      answers: [false, 1],
    };
  },

  "session_persistence.state_dir": () => {
    const [here, there] = [join(folder, "here"), join(folder, "there")];
    return {
      given: { auth: HEADER_AUTH.auth, session_persistence: { persist_capture: true, state_dir: here } },
      set: { session_persistence: { state_dir: there } },
      ask: async (server) => {
        await beginLogin(server, folder);
        // Over with, so that nothing is written once this server has been asked.
        await ask(server, "DELETE", `/api/sessions/${LOGIN}`, undefined, CAROL);
        const kept = [here, there].filter((path) => existsSync(path));
        kept.forEach((path) => {
          rmSync(path, { recursive: true });
        });
        return kept.map((path) => basename(path));
      },
      answers: [["here"], ["there"]],
    };
  },

  "session_persistence.previous_keep_days": () => ({
    given: { auth: HEADER_AUTH.auth, session_persistence: { state_dir: join(folder, "days") } },
    set: { session_persistence: { previous_keep_days: 1 } },
    ask: async (server) => (await endedLogin(server, folder)).status,
    answers: [404, 200],
  }),

  "session_persistence.previous_scrollback_lines": () => ({
    given: { auth: HEADER_AUTH.auth, session_persistence: { state_dir: join(folder, "lines"), previous_keep_days: 1 } },
    set: { session_persistence: { previous_scrollback_lines: 2 } },
    ask: async (server) => (await endedLogin(server, folder)).body.scrollback.length,
    answers: [6, 2],
  }),

  "pam.capture_socket_mode": () => {
    const path = join(folder, "mode.sock");
    return {
      // Whatever the session says of it: that is not for a session to widen.
      given: session({ connector_type: "pty_capture", connector_config: { socket_path: path, socket_mode: 0o666 } }),
      set: { pam: { capture_socket_mode: 0o660 } },
      ask: async ({ runtimes }) => {
        await runtimes.startAutoStart();
        return statSync(path).mode & 0o777;
      },
      answers: [0o600, 0o660],
    };
  },
});
