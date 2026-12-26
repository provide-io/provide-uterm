//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the settings about logins do, and what answers the servers that they name. */

import type { IncomingHttpHeaders } from "node:http";
import { userInfo } from "node:os";
import { join } from "node:path";
import { expect, vi } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { SessionDefinition } from "../server/session-status.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import { deepMerge } from "../serverconfig/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { notify } from "./pam-login.ts";

type Document = Record<string, unknown>;

/** What both ends know. */
const SHARED = "of-both-ends"; // pragma: allowlist secret

/** By what credentials the relay was told of a login. */
const told: (string | undefined)[] = [];

/** What the relay answers, and the service that knows whose a login is: that of its path. */
export function pamAnswer(path: string, question: string, { authorization }: IncomingHttpHeaders) {
  if (path.startsWith("/pam/relay")) {
    told.push(authorization);
    return { headers: {}, body: "{}" };
  }
  const body = JSON.stringify({ nonce: JSON.parse(question).nonce, owner: path.split("/").at(-1) });
  const now = String(Math.trunc(Date.now() / 1000));
  const signature = buildWebhookSignature(SHARED, Buffer.from(body), now);
  return { headers: { "X-Uterm-Signature": signature, "X-Uterm-Timestamp": now }, body };
}

/** Whether `is` comes to hold soon. */
const soon = (is: () => boolean): Promise<boolean> =>
  vi
    .waitFor(() => expect(is()).toBe(true), 1000)
    .then(
      () => true,
      () => false,
    );

/** The probes, whose sockets are in `folder` and whose services at `url`. */
export function pamProbes(folder: string, url: () => string): Record<string, () => AuthProbe> {
  const notify_socket = join(folder, "n.sock");
  const login = {
    event: "open",
    username: userInfo().username,
    tty: "pts/3",
    pid: 7,
    mode: "capture",
    capture_socket: join(folder, "c.sock"),
  };
  const CAPTURE = { notify_socket, mode: "capture" };
  const pam = (...settings: Document[]): Document => ({
    pam: settings.reduce((whole, one) => deepMerge(whole, one), {}),
  });

  /** Ask about the session of a login, if there is one, before the server ends. */
  const afterLogin =
    (of: (session: () => SessionDefinition | undefined) => unknown) =>
    async ({ app, registry }: BootstrappedServer) => {
      const stop = await app.start();
      const session = () => registry.definitions().find(({ session_id: id }) => id.startsWith("pam-"));
      // Nobody may be there to tell.
      await notify(notify_socket, login).catch(() => undefined);
      await soon(() => session() !== undefined);
      const answer = await of(session);
      await stop();
      return answer;
    };
  const type = afterLogin((session) => session()?.connector_type);
  const hooked = () => ({
    ...CAPTURE,
    capture_owner: "hook",
    capture_owner_hook_secret: SHARED,
    capture_owner_hook_url: `${url()}/pam/ada`,
  });
  const owner = afterLogin(async (session) => {
    await soon(() => session()?.owner !== null);
    return session()?.owner;
  });
  const relayed = afterLogin(async () => {
    await soon(() => told.length > 0);
    return told.splice(0).slice(0, 1);
  });

  return {
    "pam.notify_socket": () => ({
      given: pam({ mode: "capture", capture_socket_dir: folder }),
      set: pam({ notify_socket }),
      ask: type,
      answers: [undefined, "pty_capture"],
    }),
    "pam.mode": () => ({
      given: pam({ notify_socket }),
      set: pam({ mode: "capture" }),
      ask: type,
      answers: [undefined, "pty_capture"],
    }),
    "pam.auto_session": () => ({
      given: pam({ notify_socket }),
      set: pam({ auto_session: true }),
      ask: type,
      answers: [undefined, "pty"],
    }),
    "pam.auto_session_command": () => ({
      given: pam({ notify_socket, auto_session: true }),
      set: pam({ auto_session_command: "/bin/cat" }),
      ask: afterLogin((session) => session()?.connector_config.command),
      answers: ["/bin/bash", "/bin/cat"],
    }),
    "pam.capture_socket_dir": () => ({
      given: pam(CAPTURE),
      set: pam({ capture_socket_dir: join(folder, "sockets") }),
      ask: type,
      answers: ["pty_capture", undefined],
    }),
    "pam.capture_owner": () => ({
      given: pam(CAPTURE),
      set: pam({ capture_owner: "none" }),
      ask: afterLogin((session) => session()?.owner),
      answers: [login.username, null],
    }),
    "pam.capture_owner_hook_url": () => ({
      given: pam(hooked()),
      set: pam({ capture_owner_hook_url: `${url()}/pam/bob` }),
      ask: owner,
      answers: ["ada", "bob"],
    }),
    "pam.capture_owner_hook_secret": () => ({
      given: pam(hooked(), { capture_owner_hook_secret: "another" }),
      set: pam({ capture_owner_hook_secret: SHARED }),
      ask: owner,
      answers: [null, "ada"],
    }),
    "pam.capture_owner_hook_timeout_s": () => ({
      given: pam(hooked(), { capture_owner_hook_url: `${url()}/pam/slow/ada` }),
      set: pam({ capture_owner_hook_timeout_s: 0.1 }),
      ask: owner,
      answers: ["ada", null],
    }),
    "pam.tenant_id": () => ({
      given: pam(CAPTURE),
      set: pam({ tenant_id: "acme" }),
      ask: afterLogin((session) => session()?.tenant_id),
      answers: [null, "acme"],
    }),
    "pam.relay_url": () => ({
      given: pam({ notify_socket, relay_token: SHARED }),
      set: pam({ relay_url: `${url()}/pam/relay` }),
      ask: relayed,
      answers: [[], [`Bearer ${SHARED}`]],
    }),
    "pam.relay_token": () => ({
      given: pam({ notify_socket, relay_url: `${url()}/pam/relay` }),
      set: pam({ relay_token: SHARED }),
      ask: relayed,
      answers: [[], [`Bearer ${SHARED}`]],
    }),
  };
}
