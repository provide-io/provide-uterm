//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `/api/graphical-targets`: which consoles there are, and where.
 *
 * Port of the Python module `provide.uterm.server.graphical_routes`. The tenant
 * whose targets these are is the caller's own, by who it is and never by what
 * it says, and no answer holds a secret.
 */

import {
  type GraphicalTarget,
  type GraphicalTargetConfig,
  GraphicalTargetError,
  type GraphicalTargetErrorCode,
  type GraphicalTargetScope,
  InMemoryGraphicalTargetRegistry,
  makeGraphicalTarget,
  newTargetId,
  PROTOCOL_RFB,
  publicCopy,
  scopeForTenant,
  seedGraphicalTargets,
  toWireDict,
} from "../graphical/index.ts";
import { pyInt, pyStrip } from "../pycompat/index.ts";
import { type AppServices, type FeatureRoute, perApp, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
import { lastQueryValue } from "./query-params.ts";
import { sentJson } from "./request-body.ts";

const PATH = "/api/graphical-targets";

/** What a caller is told who may not, or who has no tenant. */
const DENIED = "graphical target access denied";

const INVALID = "graphical_target_invalid";

/** The most targets on a page, and how many there are when nobody says. */
const MAX_PAGE = 200;
const DEFAULT_PAGE = 100;

/** The fields a target may be sent with. Whether it is the system's is not listened to. */
const FIELDS: ReadonlySet<string> = new Set([
  "target_id",
  "tenant_id",
  "display_name",
  "protocol",
  "endpoint",
  "secret",
  "width",
  "height",
  "ca_secret_ref",
  "client_cert_secret_ref",
  "client_key_secret_ref",
  "is_system",
  "is_static",
  "config",
]);

type Body = Readonly<Record<string, unknown>>;

/** The targets of a server: the configuration's, which stay as they are, and what was added since. */
export const graphicalTargetsOf = perApp((app) => {
  const targets = new InMemoryGraphicalTargetRegistry(() => new Date(app.clock() * 1000));
  seedGraphicalTargets(targets, app.config.graphical_targets as Partial<GraphicalTargetConfig>[]);
  return targets;
});

/** A request that is refused, with a code that says why. */
class Refused extends Error {
  readonly response: Response;

  constructor(response: Response) {
    super();
    this.response = response;
  }
}

/** A refusal by `code`, which a program can go by. */
const refused = (status: number, code: string, message: string): Refused =>
  new Refused(Response.json({ detail: { code, message } }, { status }));

const NOT_FOUND = [404, "graphical_target_not_found", "graphical target not found"] as const;

/** What a refusal of the registry is answered with. Another tenant's target is not there. */
const REFUSALS: Readonly<Partial<Record<GraphicalTargetErrorCode, readonly [number, string, string]>>> = {
  IMMUTABLE: [409, "graphical_target_immutable", "static graphical target is immutable"],
  INVALID: [422, INVALID, "graphical target definition is invalid"],
  NOT_FOUND,
};

function field(body: Body, name: string): string | null {
  const value = body[name] ?? null;
  if (value !== null && typeof value !== "string") {
    throw refused(422, INVALID, `${name} must be a string`);
  }
  return value;
}

function pixels(body: Body, name: string, fallback: number): number {
  const value = body[name] ?? fallback;
  const whole = typeof value === "string" ? pyInt(value) : value;
  if (!Number.isInteger(whole)) {
    throw refused(422, INVALID, `${name} must be an integer`);
  }
  return whole as number;
}

/** The target a request describes. Whether there can be one like it is the registry's to say. */
async function described(request: Request): Promise<{ target: GraphicalTarget; given: Body }> {
  const body = await sentJson(request);
  if (body instanceof Response && body.status === 400) {
    throw new Refused(body);
  }
  if (
    body instanceof Response ||
    typeof body !== "object" ||
    body === null ||
    Array.isArray(body) ||
    Object.keys(body).some((name) => !FIELDS.has(name))
  ) {
    throw refused(422, INVALID, "invalid request body");
  }
  const given = body as Body;
  const { config } = given;
  const target = makeGraphicalTarget({
    displayName: field(given, "display_name") ?? "",
    targetId: field(given, "target_id") ?? "",
    protocol: field(given, "protocol") || PROTOCOL_RFB,
    endpoint: field(given, "endpoint"),
    secret: field(given, "secret"),
    caSecretRef: field(given, "ca_secret_ref"),
    clientCertSecretRef: field(given, "client_cert_secret_ref"),
    clientKeySecretRef: field(given, "client_key_secret_ref"),
    width: pixels(given, "width", 640),
    height: pixels(given, "height", 480),
    config: typeof config === "object" && !Array.isArray(config) ? { ...config } : {},
  });
  if ("tenant_id" in given) {
    throw refused(422, "tenant_managed", "tenant_id is assigned from authenticated identity");
  }
  return { target, given };
}

/**
 * Refuse an update that leaves out what no answer shows, and is set.
 *
 * Whoever sends back what they were shown leaves it out without knowing.
 * Dropped, it would lock everybody out of the console; kept, it would go to the
 * address in the update, which may be another.
 */
function refuseForgetting(existing: GraphicalTarget, given: Body): void {
  const set = {
    secret: existing.secret,
    ca_secret_ref: existing.caSecretRef,
    client_cert_secret_ref: existing.clientCertSecretRef,
    client_key_secret_ref: existing.clientKeySecretRef,
  };
  const forgotten = Object.entries(set).flatMap(([name, value]) => (value === null || name in given ? [] : [name]));
  if (forgotten.length > 0) {
    const names = forgotten.join(", ");
    throw refused(422, INVALID, `${names} is set and not in the update: send it again, or null to remove it`);
  }
}

const shown = (target: GraphicalTarget): Record<string, unknown> => toWireDict(publicCopy(target));

/** A route for whoever holds `capability` and has a tenant. */
function route(
  method: FeatureRoute["method"],
  template: string,
  capability: string,
  answer: (
    targets: InMemoryGraphicalTargetRegistry,
    scope: GraphicalTargetScope & { tenantId: string },
    call: RouteCall,
  ) => Promise<Response>,
): FeatureRoute {
  return {
    method,
    template,
    async handle(app: AppServices, call) {
      const { principal } = call;
      const scope = scopeForTenant(principal.tenant_id ?? "");
      if (scope === null || !(await app.hub.authorization.hasCapability(principal, capability))) {
        return refusal(403, DENIED);
      }
      try {
        return await answer(graphicalTargetsOf(app), scope as typeof scope & { tenantId: string }, call);
      } catch (error) {
        if (error instanceof GraphicalTargetError) {
          return refused(...(REFUSALS[error.code] ?? NOT_FOUND)).response;
        }
        if (error instanceof Refused) {
          return error.response;
        }
        throw error;
      }
    },
  };
}

/** A number of the query, which says `message` when it is none of `least` to `most`. */
function paged(url: URL, name: string, fallback: number, least: number, most: number, message: string): number {
  const raw = pyStrip(lastQueryValue(url.searchParams, name) ?? "");
  const value = raw === "" ? fallback : pyInt(raw);
  if (value === undefined || value < least || value > most) {
    throw refused(422, INVALID, message);
  }
  return value;
}

export const GRAPHICAL_TARGETS: ServerFeature = {
  // What is wrong with a configured target stops the server and not a caller.
  install: graphicalTargetsOf,
  routes: [
    route("GET", PATH, "graphical.target.read", async (targets, scope, { url }) => {
      const limit = paged(url, "limit", DEFAULT_PAGE, 1, MAX_PAGE, "limit must be between 1 and 200");
      const offset = paged(url, "offset", 0, 0, Number.POSITIVE_INFINITY, "offset must be non-negative");
      const rows = targets.list(scope);
      const items = rows.slice(offset, offset + limit).map(shown);
      return Response.json({ items, limit, offset, total: rows.length });
    }),

    route("GET", `${PATH}/{target_id}`, "graphical.target.read", async (targets, scope, { params }) => {
      const target = targets.get(scope, params.target_id as string);
      if (target === null) {
        throw refused(...NOT_FOUND);
      }
      return Response.json(shown(target));
    }),

    route("POST", PATH, "graphical.target.manage", async (targets, scope, { request, principal }) => {
      const { target, given } = await described(request);
      if ("target_id" in given) {
        throw refused(422, INVALID, "target_id is server-assigned and cannot be supplied");
      }
      const created = targets.create(scope, {
        ...target,
        tenantId: scope.tenantId,
        targetId: newTargetId(),
        createdBy: principal.subject_id,
        displayName: pyStrip(target.displayName) === "" ? "graphical-target" : target.displayName,
      });
      return Response.json(shown(created), { status: 201 });
    }),

    route("PUT", `${PATH}/{target_id}`, "graphical.target.manage", async (targets, scope, call) => {
      const targetId = call.params.target_id as string;
      const { target, given } = await described(call.request);
      if (target.targetId !== "" && target.targetId !== targetId) {
        throw refused(409, "target_id_mismatch", "target_id must match the request path");
      }
      const existing = targets.get(scope, targetId);
      if (existing === null) {
        throw refused(...NOT_FOUND);
      }
      refuseForgetting(existing, given);
      const updated = targets.update(scope, {
        ...target,
        targetId,
        tenantId: existing.tenantId,
        isSystem: existing.isSystem,
        updatedBy: call.principal.subject_id,
        displayName: pyStrip(target.displayName) === "" ? existing.displayName : target.displayName,
      });
      return Response.json(shown(updated));
    }),

    route("DELETE", `${PATH}/{target_id}`, "graphical.target.manage", async (targets, scope, { params }) => {
      targets.delete(scope, params.target_id as string);
      return new Response(null, { status: 204 });
    }),
  ],
};
