//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the settings about the pages do: their paths, their cookies and where they load from. */

import { expect } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";

type Document = Record<string, unknown>;

/** The probes, on servers with `JWT` whose pages somebody with the headers of `bearer` opens. */
export function pageProbes(
  JWT: Document,
  bearer: (server: BootstrappedServer) => Record<string, string>,
): Record<string, () => AuthProbe> {
  /** What `part` finds in the page at `path`, with the cookies it sets. */
  const page = (path: string, part: RegExp) => async (server: BootstrappedServer) => {
    const answer = await server.app.handle(new Request(`http://127.0.0.1${path}`, { headers: bearer(server) }));
    return part.exec([...answer.headers.getSetCookie(), await answer.text()].join("\n"))?.[1];
  };
  return {
    "server.title": () => ({
      given: JWT,
      set: { server: { title: "Elsewhere" } },
      ask: page("/app/", /<title>(.*?)</),
      answers: ["provide-uterm-server", "Elsewhere"],
    }),
    "auth.principal_cookie": () => ({
      given: JWT,
      set: { auth: { principal_cookie: "who" } },
      ask: page("/app/", /(\w+)=alice/),
      answers: ["uterm_principal", "who"],
    }),
    "auth.surface_cookie": () => ({
      given: JWT,
      set: { auth: { surface_cookie: "side" } },
      ask: page("/app/", /(\w+)=operator;/),
      answers: ["uterm_surface", "side"],
    }),
    "ui.app_path": () => ({
      given: JWT,
      set: { ui: { app_path: "/elsewhere" } },
      ask: page("/elsewhere/", /"app_path": "(.*?)"/),
      answers: [undefined, "/elsewhere"],
    }),
    "ui.assets_path": () => ({
      given: JWT,
      set: { ui: { assets_path: "/elsewhere" } },
      ask: page("/app/", /"assets_path": "(.*?)"/),
      answers: ["/_terminal", "/elsewhere"],
    }),
    "ui.xterm_cdn": () => ({
      given: JWT,
      set: { ui: { xterm_cdn: "/x" } },
      ask: page("/app/", /src='([^']*)\/lib\/xterm.js'/),
      answers: [expect.stringContaining("@xterm/xterm@"), "/x"],
    }),
    "ui.fitaddon_cdn": () => ({
      given: JWT,
      set: { ui: { fitaddon_cdn: "/x" } },
      ask: page("/app/", /src='([^']*)\/lib\/addon-fit.js'/),
      answers: [expect.stringContaining("@xterm/addon-fit@"), "/x"],
    }),
    "ui.fonts_cdn": () => ({
      given: JWT,
      set: { ui: { fonts_cdn: "/x" } },
      ask: page("/app/", /<link href='([^']*)' rel/),
      answers: [expect.stringContaining("family="), "/x"],
    }),
    "ui.xterm_cdn_integrity": () => ({
      given: JWT,
      set: { ui: { xterm_cdn_integrity: "sha384-x" } },
      ask: page("/app/", /xterm.js' integrity='(.*?)'/),
      answers: [undefined, "sha384-x"],
    }),
    "ui.fitaddon_cdn_integrity": () => ({
      given: JWT,
      set: { ui: { fitaddon_cdn_integrity: "sha384-x" } },
      ask: page("/app/", /addon-fit.js' integrity='(.*?)'/),
      answers: [undefined, "sha384-x"],
    }),
  };
}
