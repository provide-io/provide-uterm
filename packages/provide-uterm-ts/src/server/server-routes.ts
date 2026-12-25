//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Every route the server has, and which of them anybody may ask.
 *
 * The application answers nothing that is not in this table, and asks who is
 * calling before everything in it that does not say `public`.
 * `route-access.test.ts` names each one again, by which of the two it is.
 */

import type { HttpMethod } from "../api-routes/index.ts";
import type { ServerFeature } from "./feature.ts";
import { FEATURES } from "./features.ts";
import { matchesShape } from "./route-binding.ts";

/** One route. */
export interface ServerRoute {
  /** `WS` for a path that is upgraded to a WebSocket. */
  method: HttpMethod | "WS";
  template: string;
  /** Whether it is answered without asking who is calling. */
  public?: true;
}

/** The probes, and what each feature adds. */
export const SERVER_ROUTES: readonly ServerRoute[] = [
  { method: "GET", template: "/api/health", public: true },
  { method: "GET", template: "/healthz", public: true },
  { method: "GET", template: "/readyz", public: true },
  ...FEATURES.flatMap(routesOf),
];

/** What a feature adds to the table. */
function routesOf({ routes = [], sockets = [] }: ServerFeature): ServerRoute[] {
  return [
    ...routes.map(({ method, template }) => ({ method, template })),
    ...sockets.map(({ template }) => ({ method: "WS" as const, template })),
  ];
}

/** The routes whose path has this one's shape, whatever their method. */
export function routesAt(path: string): ServerRoute[] {
  return SERVER_ROUTES.filter((route) => matchesShape(path, route.template));
}

/** The parts of `path` that `template` names, decoded. */
export function pathParams(path: string, template: string): Record<string, string> {
  const segments = path.split("/");
  return Object.fromEntries(
    template
      .split("/")
      .flatMap((name, index) =>
        name.startsWith("{") ? [[name.slice(1, -1), decoded(segments[index] as string)]] : [],
      ),
  );
}

/** A segment as it was meant. One that is not well encoded stands for itself. */
function decoded(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}
