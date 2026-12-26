//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server does with and without each setting its tunnels and their links are made by. */

import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { ask } from "./served.ts";

/** What a tunnel's maker is told, by whom `of` is asked. */
const made =
  (of: (tunnel: { share_url: string; expires_at: number }, server: BootstrappedServer) => unknown) =>
  async (server: BootstrappedServer) => {
    const headers = { Authorization: `Bearer ${server.token}` };
    return of((await ask(server, "POST", "/api/tunnels", {}, headers)).body, server);
  };

/** The attributes of the cookie a link leaves, of those that `pattern` finds. */
const cookie = (pattern: RegExp) =>
  made(async ({ share_url }, { app }) => {
    const { pathname, search } = new URL(share_url);
    const { headers } = await app.handle(new Request(`http://127.0.0.1${pathname}${search}`));
    return pattern.exec(headers.get("set-cookie") ?? "")?.[0] ?? "without";
  });

/** Whether a link that was asked for from one address is good at another. */
const elsewhere = made(async ({ share_url }, { app }) => {
  const { pathname, search } = new URL(share_url);
  const { headers } = await app.handle(new Request(`http://127.0.0.1${pathname}${search}`), "192.0.2.2");
  const held = { cookie: headers.get("set-cookie")?.split(";")[0] ?? "" };
  const session = `/api/sessions/${pathname.split("/").at(-1)}`;
  return (await app.handle(new Request(`http://127.0.0.1${session}`, { headers: held }), "192.0.2.2")).status;
});

const lifetime = made(({ expires_at }) => Math.round((expires_at - Date.now() / 1000) / 60));

export const tunnelProbes: Record<string, () => AuthProbe> = {
  "server.public_base_url": () => ({
    set: { server: { public_base_url: "https://box.example" } },
    ask: made(({ share_url }) => new URL(share_url).origin),
    answers: ["http://127.0.0.1:8780", "https://box.example"],
  }),
  "tunnel.token_ttl_s": () => ({ set: { tunnel: { token_ttl_s: 600 } }, ask: lifetime, answers: [60, 10] }),
  "tunnel.cookie_secure": () => ({
    set: { tunnel: { cookie_secure: false } },
    ask: cookie(/Secure/),
    answers: ["Secure", "without"],
  }),
  "tunnel.cookie_samesite": () => ({
    set: { tunnel: { cookie_samesite: "strict" } },
    ask: cookie(/SameSite=\w+/),
    answers: ["SameSite=lax", "SameSite=strict"],
  }),
  "tunnel.ip_binding": () => ({ set: { tunnel: { ip_binding: true } }, ask: elsewhere, answers: [200, 401] }),
};
