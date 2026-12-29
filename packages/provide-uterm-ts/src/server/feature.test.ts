//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a part of the server is given to build on. */

import { describe, expect, it, vi } from "vitest";
import { serve } from "../testing/served.ts";
import { type AppServices, perApp, settingsOf } from "./feature.ts";
import { FEATURES } from "./features.ts";

/** The services of the applications that were built meanwhile. */
function installing(build: () => void): AppServices[] {
  const seen: AppServices[] = [];
  const feature = { install: (app: AppServices) => void seen.push(app) };
  const features = FEATURES as (typeof feature)[];
  features.push(feature);
  try {
    build();
  } finally {
    features.splice(features.indexOf(feature), 1);
  }
  return seen;
}

describe("a part of the server", () => {
  it("is installed into each application as it is built, and reads its configuration", () => {
    const apps = installing(() => {
      serve([], { profiles: { directory: "/one" } });
      serve([]);
    });
    expect(apps.map((app) => settingsOf(app, "profiles"))).toEqual([
      { directory: "/one" },
      { directory: expect.any(String) },
    ]);
  });

  it("keeps one of its own things for each application", () => {
    const [one, other] = installing(() => {
      serve([]);
      serve([]);
    }) as [AppServices, AppServices];
    const make = vi.fn((app: AppServices) => ({ app }));
    const thing = perApp(make);
    expect(make).not.toHaveBeenCalled();
    expect(thing(one)).toBe(thing(one));
    expect(thing(one).app).toBe(one);
    expect(thing(other)).not.toBe(thing(one));
    expect(make).toHaveBeenCalledTimes(2);
  });
});
