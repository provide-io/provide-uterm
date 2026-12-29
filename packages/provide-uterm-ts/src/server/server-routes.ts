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
import type { AppServices, FeatureRoute, ServerFeature } from "./feature.ts";
import { FEATURES } from "./features.ts";
import { decoded, matchesShape } from "./route-binding.ts";

/** One route. */
export interface ServerRoute {
  /** `WS` for a path that is upgraded to a WebSocket. */
  method: HttpMethod | "WS";
  template: string;
  /** Whether it is answered without asking who is calling. */
  public?: true;
}

/** What the features answer in `app`, those whose paths its configuration decides among them. */
export function featureRoutes(app: AppServices): FeatureRoute[] {
  return FEATURES.flatMap((feature) => [...(feature.routes ?? []), ...(feature.mounted?.(app) ?? [])]);
}

/** The paths that are upgraded. */
export const SOCKET_ROUTES: readonly ServerRoute[] = FEATURES.flatMap(({ sockets = [] }: ServerFeature) =>
  sockets.map(({ template }) => ({ method: "WS" as const, template })),
);

/** The last part of a template that stands for all that follows. */
const REST = /\/\{\*(\w+)\}$/;

/** Whether `path` has the shape of `template`, whatever the grammar of its parts. */
export function isAt(path: string, template: string): boolean {
  const mount = template.replace(REST, "/");
  return mount === template ? matchesShape(path, template) : path.startsWith(mount);
}

/** The parts of `path` that `template` names, decoded. */
export function pathParams(path: string, template: string): Record<string, string> {
  const [end, rest] = REST.exec(template) ?? [];
  if (end !== undefined && rest !== undefined) {
    // As it was sent: whether an encoded slash is one is for the handler to say.
    return { [rest]: path.slice(template.length - end.length + 1) };
  }
  const segments = path.split("/");
  return Object.fromEntries(
    template
      .split("/")
      .flatMap((name, index) =>
        name.startsWith("{") ? [[name.slice(1, -1), decoded(segments[index] as string)]] : [],
      ),
  );
}
