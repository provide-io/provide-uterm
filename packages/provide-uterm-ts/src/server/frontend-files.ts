//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The files of the built frontend.
 *
 * They are for anybody, so what decides is only whether a path names a file
 * below the directory: one address for each, and nothing a link leads out to.
 */

import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { extname, join, sep } from "node:path";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import { fileResponse } from "./file-response.ts";
import type { FrontendBuild } from "./page-html.ts";
import { decoded } from "./route-binding.ts";

/** Longest path below the mount, in characters. */
const MAX_PATH = 1024;

/** What a file is, by how its name ends. */
const MEDIA_TYPES: Readonly<Record<string, string>> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".json": "application/json",
  ".map": "application/json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/vnd.microsoft.icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".wasm": "application/wasm",
};

/** Where each manifest may be. The names without a leading dot survive packaging. */
const VITE_MANIFESTS = ["vite-manifest.json", join(".vite", "manifest.json")];
const VANILLA_MANIFESTS = [join(".vite", "vanilla-manifest.json"), "vanilla-manifest.json"];

/** The manifests of the build in `directory`. One that cannot be read is as good as none. */
export function readBuild(directory: string | undefined, logger: Logger): FrontendBuild {
  const read = (names: readonly string[]): unknown => {
    const path = names.map((name) => directory && join(directory, name)).find((one) => one && existsSync(one));
    try {
      return path === undefined ? undefined : JSON.parse(readFileSync(path, "utf8"));
    } catch (error) {
      logger.warn({ path, error: diagnosticCode(error) }, "frontend_manifest_unreadable");
      return undefined;
    }
  };
  return { vite: read(VITE_MANIFESTS), vanilla: read(VANILLA_MANIFESTS) };
}

/** What a build of the frontend has at least. */
const REQUIRED = ["hijack.html", "terminal.html", "vnc.html"];

/** @throws When `directory` does not hold a build of the frontend, with what is missing. */
export function requireFrontend(directory: string): void {
  const missing = REQUIRED.filter((name) => !existsSync(join(directory, name)));
  if (!VITE_MANIFESTS.some((name) => existsSync(join(directory, name)))) {
    missing.push(VITE_MANIFESTS.join(" or "));
  }
  if (missing.length > 0) {
    throw new Error(`missing required frontend assets in ${directory}: ${missing.join(", ")}`);
  }
}

/** The file below `directory` that `path` names, or nothing. */
function locate(directory: string, path: string): string | undefined {
  const parts = path.split("/").map(decoded);
  // An encoded separator would make one part look like two.
  const plain = (part: string) => !["", ".", ".."].includes(part) && !/[/\\\p{Cc}]/u.test(part);
  if (path.length > MAX_PATH || !parts.every(plain)) {
    return undefined;
  }
  try {
    const root = realpathSync(directory);
    const file = realpathSync(join(root, ...parts));
    // Looked at before it is opened: opening a pipe would wait for a writer.
    return file.startsWith(root + sep) && statSync(file).isFile() ? file : undefined;
  } catch {
    return undefined;
  }
}

/** Whether who asks has the file as it is: Starlette's `is_not_modified`. */
function known(asked: Headers, sent: Headers): boolean {
  const tags = asked.get("if-none-match");
  if (tags !== null) {
    return tags.split(",").some((tag) => tag.trim() === "*" || tag.trim().replace(/^W\//, "") === sent.get("etag"));
  }
  return Date.parse(asked.get("if-modified-since") ?? "") >= Date.parse(sent.get("last-modified") as string);
}

/**
 * The file at the still encoded `path` below `directory`, as `request` asks for it.
 *
 * @returns Nothing when there is none.
 */
export function frontendFile(directory: string, path: string, request: Request): Response | undefined {
  const file = locate(directory, path);
  if (file === undefined) {
    return undefined;
  }
  const mediaType = MEDIA_TYPES[extname(file).toLowerCase()] ?? "application/octet-stream";
  const answer = fileResponse(file, { mediaType, requestHeaders: request.headers });
  const { headers } = answer;
  if (known(request.headers, headers)) {
    return new Response(null, {
      status: 304,
      headers: { etag: headers.get("etag") as string },
    });
  }
  return request.method === "HEAD" ? new Response(null, { status: answer.status, headers }) : answer;
}
