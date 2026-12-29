//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A server on which somebody shares a session by the links of a tunnel. */

import type { BootstrapOptions, BootstrappedServer } from "../server/bootstrap.ts";
import type { AppServices } from "../server/feature.ts";
import { FEATURES } from "../server/features.ts";
import { tunnelsOf } from "../server/tunnels.ts";
import type { SocketHandler } from "../server/ws/connection.ts";
import { serve } from "./served.ts";
import { FakeSocket, joinWorker, settled, WORKER_TOKEN } from "./socket-harness.ts";

/** Callers a proxy names, as those of the corpus are. */
export const HEADER_AUTH = {
  auth: { mode: "header", header_mode_acknowledged: true, worker_bearer_token: WORKER_TOKEN },
};
export const as = (name: string, role: string) => ({ "x-uterm-principal": name, "x-uterm-role": role });
export const CAROL = as("carol", "admin");

/** Follow a link, and say where it leads and what the browser then has. */
export async function follow({ app }: BootstrappedServer, url: string, headers: Record<string, string> = {}) {
  const answer = await app.handle(new Request(new URL(url, "http://127.0.0.1"), { headers }));
  const cookie = answer.headers.get("set-cookie");
  return {
    status: answer.status,
    location: answer.headers.get("location"),
    cookie,
    held: { cookie: cookie?.split(";")[0] ?? "" },
    detail: answer.status === 302 ? undefined : (await answer.json()).detail,
  };
}

/** The role a browser has in a session, or nothing when it is not let in. */
export async function roleOf(server: BootstrappedServer, sessionId: string, headers: Record<string, string>) {
  const upgrade = new Request(`http://127.0.0.1/ws/browser/${sessionId}/term`, { headers });
  const handler = await server.app.upgrade(upgrade);
  if (handler instanceof Response) {
    return null;
  }
  const socket = new FakeSocket().serve(handler as SocketHandler);
  await settled();
  const role = socket.of("hello")[0]?.role ?? null;
  await socket.leave();
  return role;
}

/** What `build` makes, and the services of the application in it. */
export function built(build: () => BootstrappedServer): { server: BootstrappedServer; app: AppServices } {
  let app: AppServices | undefined;
  const feature = {
    install: (one: AppServices) => {
      app = one;
    },
  };
  const features = FEATURES as (typeof feature)[];
  features.push(feature);
  try {
    const server = build();
    return { server, app: app as unknown as AppServices };
  } finally {
    features.splice(features.indexOf(feature), 1);
  }
}

/** A server on which alice shares a private session that has a worker, and has one that nobody shares. */
export async function sharing(
  document: Record<string, unknown> = {},
  options: BootstrapOptions = {},
  session: Record<string, unknown> = {},
) {
  const shared = { owner: "alice", visibility: "private", input_mode: "hijack", ...session };
  const sessions = ["s1", "s2"].map((session_id) => ({ session_id, ...shared }));
  const { server, app } = built(() => serve(sessions, { ...HEADER_AUTH, ...document }, options));
  const grant = tunnelsOf(app).open("s1", { type: "terminal", ttlS: 3600, clientAddress: undefined });
  await joinWorker(server.hub, "s1");
  const links = {
    share: (await follow(server, `/s/s1?invite=${grant.shareInvite}`)).held,
    control: (await follow(server, `/s/s1?invite=${grant.controlInvite}`)).held,
  };
  return { server, links, grant };
}
