//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { isInternalHost, validateSessionCreate } from "./index.ts";

const corpus = loadGolden<{
  hosts: { host: string; internal: boolean }[];
  urls: { url: string; rejection: unknown }[];
}>("mcpwire_golden.json");

it.each(corpus.hosts)("classifies $host", ({ host, internal }) => expect(isInternalHost(host)).toBe(internal));
it.each(corpus.urls)("checks $url", ({ url, rejection }) =>
  expect(validateSessionCreate({ connectorType: "websocket", url }) ?? null).toEqual(rejection),
);
