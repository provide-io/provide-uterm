//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The files of the frontend's build.
 *
 * Port of `provide.uterm.cloudflare.ui.assets`.
 *
 * wrangler uploads the folder that the build writes, and binds it. Every
 * request comes to the Worker first, which is what puts the headers on a file
 * that a browser keeps to.
 */

import { jsonResponse } from "./http.ts";
import type { WorkerEnv } from "./workerd.ts";

/** Where the build says which file is which. */
const MANIFEST = "vite-manifest.json";

/** What the build calls the application. */
const APPLICATION = "src/main.tsx";

/** The folder of the build that has everything but the pages. */
const BUILD_FOLDER = "assets";

/** The answer to somebody who wants to do more than read, or nothing. */
export function refuseWriting(request: Request): Response | undefined {
  return ["GET", "HEAD"].includes(request.method)
    ? undefined
    : jsonResponse({ error: "method not allowed" }, 405, { Allow: "GET, HEAD" });
}

/** A file of the build, or nothing when there is none of that name. */
async function find({ ASSETS }: WorkerEnv, name: string, request: Request): Promise<Response | undefined> {
  const url = new URL(request.url);
  url.search = "";
  url.pathname = name;
  const known = request.headers.get("If-None-Match");
  const response = await ASSETS?.fetch(
    new Request(url, { method: request.method, headers: known === null ? {} : { "If-None-Match": known } }),
  );
  return response?.status === 404 ? undefined : response;
}

/**
 * Serve a file of the build to anybody.
 *
 * The pages of the build name their files relative to themselves, so one that
 * is served at the top asks for them without the folder that they are in.
 */
export async function serveAsset(request: Request, env: WorkerEnv, name: string): Promise<Response> {
  return (
    refuseWriting(request) ??
    (await find(env, name, request)) ??
    (await find(env, `${BUILD_FOLDER}/${name}`, request)) ??
    new Response("not found", { status: 404, headers: { "Content-Type": "text/plain; charset=utf-8" } })
  );
}

/** What a page has to load of the build. */
export interface ApplicationFiles {
  script: string;
  styles: string[];
}

/** The files of the application, or nothing while it has not been built. */
export async function applicationFiles(request: Request, env: WorkerEnv): Promise<ApplicationFiles | undefined> {
  const manifest = await find(env, MANIFEST, new Request(request.url));
  const { file, css = [] } =
    ((await manifest?.json()) as Record<string, { file?: string; css?: string[] }> | undefined)?.[APPLICATION] ?? {};
  return file === undefined ? undefined : { script: file, styles: css };
}
