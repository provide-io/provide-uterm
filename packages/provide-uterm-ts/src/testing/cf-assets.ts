//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The files of a frontend's build, for tests that run without workerd. */

import type { WorkerEnv } from "../cloudflare/index.ts";

/** What a build writes, with what each file is served as. */
const BUILD: Record<string, [type: string, body: string]> = {
  "/hijack.html": ["text/html; charset=utf-8", "<script src='./assets/hijack-1.js'></script>"],
  "/assets/hijack-1.js": ["text/javascript; charset=utf-8", "hijack()"],
  "/assets/main-1.js": ["text/javascript; charset=utf-8", "main()"],
  "/assets/main-1.css": ["text/css; charset=utf-8", "main {}"],
};
export const MANIFEST_PATH = "/vite-manifest.json";
const MANIFEST = { "src/main.tsx": { file: "assets/main-1.js", css: ["assets/main-1.css"] } };
const ETAG = '"1"';

/** Such a build, bound the way wrangler binds it. */
export class FakeAssets {
  readonly files = new Map(Object.entries(BUILD));
  readonly asked: Request[] = [];

  constructor(manifest: unknown = MANIFEST) {
    this.files.set(MANIFEST_PATH, ["application/json", JSON.stringify(manifest)]);
  }

  readonly binding: NonNullable<WorkerEnv["ASSETS"]> = {
    fetch: async (request) => {
      this.asked.push(request);
      const found = this.files.get(new URL(request.url).pathname);
      if (found === undefined) {
        return new Response(null, { status: 404 });
      }
      const [type, body] = found;
      return request.headers.get("If-None-Match") === ETAG
        ? new Response(null, { status: 304, headers: { ETag: ETAG } })
        : new Response(body, { headers: { "Content-Type": type, ETag: ETAG } });
    },
  };
}
