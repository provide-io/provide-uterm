//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * No setting is accepted and quietly ignored.
 *
 * The table names every setting the schema has. What it calls refused or
 * warned about is shown to be, setting by setting, by starting a server; what
 * it calls applied is shown to be in `setting-applied.test.ts`.
 */

import { generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  loadServerDocument,
  SECTION_FIELD_SPECS,
  SERVER_CONFIG_DEFAULTS,
  TOP_LEVEL_FIELD_SPEC,
} from "../serverconfig/index.ts";
import { type Logger, noopLogger } from "../telemetry/index.ts";
import { bootstrapServer, ServerBootstrapError } from "./bootstrap.ts";
import { SETTING_SUPPORT, type SettingHandling } from "./setting-support-table.ts";

type Document = Record<string, unknown>;
type Code = string | readonly string[];

const REPOSITORY = join(import.meta.dirname, "..", "..", "..", "..");

/** Every setting of the schema, by the name an operator writes it under, and what it takes. */
const SCHEMA: ReadonlyMap<string, Code> = new Map(
  Object.entries(TOP_LEVEL_FIELD_SPEC).flatMap(([field, code]): [string, Code][] => {
    const section = typeof code === "string" ? /^model:(\w+)/.exec(code)?.[1] : undefined;
    // No part of a console is served, so the section is one setting.
    if (section === undefined || field === "graphical_targets") {
      return [[field, code]];
    }
    const fields = SECTION_FIELD_SPECS[section as keyof typeof SECTION_FIELD_SPECS];
    return Object.entries(fields).map(([key, spec]) => [`${field}.${key}`, spec]);
  }),
);

const named = (handling: SettingHandling): string[] =>
  Object.keys(SETTING_SUPPORT).filter((name) => SETTING_SUPPORT[name]?.handling === handling);

/** A value that would betray itself in a message. */
const TELLTALE = "https://telltale.example/x";

const GATEWAY_KEY = generateKeyPairSync("ec", {
  namedCurve: "P-256",
  publicKeyEncoding: { type: "spki", format: "pem" },
}).publicKey;

/** What some settings have to be, or be next to, to pass the schema. */
const PARTICULAR: Readonly<Record<string, Document>> = {
  "auth.gateways": { gateways: [{ id: "office", public_key: GATEWAY_KEY }] },
  "control_plane.backend": { backend: "sqlite", database_url: TELLTALE },
  "session_persistence.persist_capture": { persist_capture: true, state_dir: "/telltale" },
  "session_persistence.previous_keep_days": { previous_keep_days: 1, state_dir: "/telltale" },
  "session_persistence.state_dir": { state_dir: "/telltale" },
  "audit.chain_enabled": { chain_enabled: true, chain_file: TELLTALE },
  "pam.tenant_id": { tenant_id: "telltale" },
  "pam.capture_owner": { capture_owner: "none" },
  "pam.capture_socket_mode": { capture_socket_mode: 0o660 },
};

/** A value of this kind that is not `usual`. */
function other(code: Code, usual: unknown): unknown {
  if (typeof code !== "string") {
    return code.find((choice) => choice !== usual);
  }
  const kind = code.replace(/[?!]$/, "");
  switch (kind) {
    case "bool":
      return !usual;
    case "int":
    case "float":
      return Number(usual) + 1;
    case "int[]":
      return [7];
    case "str[]":
      return [TELLTALE];
    case "model:GraphicalTargetConfig[]":
      return [{ target_id: "console", target_address: TELLTALE }];
    default:
      return TELLTALE;
  }
}

/** A document that sets `name` to something other than its default. */
function documentSetting(name: string): Document {
  const [section, key] = name.split(".") as [string, string | undefined];
  const usual = SERVER_CONFIG_DEFAULTS[section];
  if (key === undefined) {
    return { [section]: other(SCHEMA.get(name) as Code, usual) };
  }
  if (section === "sessions") {
    const [plain] = usual as [Document];
    return { sessions: [{ session_id: "one", [key]: other(SCHEMA.get(name) as Code, plain[key]) }] };
  }
  return {
    [section]: PARTICULAR[name] ?? { [key]: other(SCHEMA.get(name) as Code, (usual as Document)[key]) },
  };
}

/** Start with `document`, and give what the log was told. */
function warningsOf(document: Document, authMode?: string): [Document, string | undefined][] {
  const warn = vi.fn<Logger["warn"]>();
  bootstrapServer({ document, authMode, logger: { ...noopLogger, warn } });
  return warn.mock.calls.map(([fields, message]) => [fields, message]);
}

describe("the table of settings", () => {
  it("names every setting of the schema, and nothing else", () => {
    expect(Object.keys(SETTING_SUPPORT).sort()).toEqual([...SCHEMA.keys()].sort());
  });

  it("says why, for each", () => {
    for (const [name, { reason }] of Object.entries(SETTING_SUPPORT)) {
      expect(reason, name).toMatch(/^[a-zA-Z].{8,}[^.]$/);
    }
  });
});

describe("a setting that must not be ignored", () => {
  it.each(named("refused"))("stops the server: %s", (name) => {
    const start = () => bootstrapServer({ document: documentSetting(name) });
    expect(start).toThrow(ServerBootstrapError);
    expect(start).toThrow(
      new ServerBootstrapError(
        `${name}: the TypeScript server does not implement this setting: ${SETTING_SUPPORT[name]?.reason}`,
      ),
    );
  });

  it.each([[{ recording: { store_type: "webhook" } }, "recording.store_type", "local, memory, null"]])(
    "is as much a value that is not served: %j",
    (document, name, served) => {
      expect(() => bootstrapServer({ document })).toThrow(
        new ServerBootstrapError(`${name}: the TypeScript server does not implement this value: it serves ${served}`),
      );
    },
  );

  it("is named with every other one, and none is warned about by then", () => {
    const warn = vi.fn<Logger["warn"]>();
    const document = {
      server: { title: "x" },
      recording: { screen_interval_s: 60 },
      control_plane: { backend: "sqlite", database_url: "sqlite:///x" },
    };
    let message = "";
    try {
      bootstrapServer({ document, logger: { ...noopLogger, warn } });
    } catch (error) {
      ({ message } = error as Error);
    }
    expect(message.split("\n").map((line) => line.split(":")[0])).toEqual([
      "control_plane.backend",
      "recording.screen_interval_s",
    ]);
    expect(warn).not.toHaveBeenCalled();
  });

  it("is a misspelt one too, with where it stands", () => {
    const document = { recording: { retention: 5 }, governence: {} };
    expect(() => bootstrapServer({ document })).toThrow(
      new ServerBootstrapError(
        "recording.retention: Extra inputs are not permitted\ngovernence: Extra inputs are not permitted",
      ),
    );
  });
});

describe("a setting without effect", () => {
  it.each(named("warned"))("is warned about: %s", (name) => {
    const told = warningsOf(documentSetting(name));
    const session = name.startsWith("sessions.") ? { session_id: "one" } : {};
    expect(told).toStrictEqual([
      [{ name, reason: SETTING_SUPPORT[name]?.reason, ...session }, "setting_without_effect"],
    ]);
    expect(JSON.stringify(told)).not.toContain("telltale");
  });

  it("is an empty text too, where there is a text by default", () => {
    expect(warningsOf({ pam: { auto_session_command: "" } }).map(([fields]) => fields.name)).toEqual([
      "pam.auto_session_command",
    ]);
  });

  it("is said for each session that has it", () => {
    const sessions = [{ session_id: "a", presence: true }, { session_id: "b" }, { session_id: "c", presence: true }];
    expect(warningsOf({ sessions }).map(([fields]) => fields.session_id)).toEqual(["a", "c"]);
  });

  it("is said to the server's own log when nobody brings one", () => {
    const write = vi.spyOn(process.stderr, "write").mockReturnValue(true);
    try {
      bootstrapServer({ document: { pam: { auto_session_command: "x" } } });
      expect(write.mock.calls.join("")).toContain("provide.uterm.server.config");
    } finally {
      write.mockRestore();
    }
  });
});

describe("a document that asks for nothing new", () => {
  it("starts in silence when it is empty, and when it spells out every default", () => {
    expect(warningsOf({})).toEqual([]);
    expect(warningsOf(structuredClone(SERVER_CONFIG_DEFAULTS))).toEqual([]);
  });

  it("may write a default in another way", () => {
    const document = {
      auth: { delegate_roles: "yes", jwt_jwks_url: "", mode: " DEV_TOKEN " },
      governance: { authz_webhook_url: "" },
      recording: { retention_s: "0", directory: "./.uterm-recordings/" },
      browser_rate_limit_per_sec: "300",
    };
    expect(warningsOf(document)).toEqual([]);
  });

  it("starts from the example configurations the repository ships", async () => {
    const load = (name: string) => loadServerDocument(join(REPOSITORY, "scripts", `uterm-server.${name}toml`));
    expect(warningsOf(load("jwt.example."))).toEqual([]);
    const document = load("example.");
    expect(warningsOf(document)).toEqual([]);
    // What a session writes beside the schema's own keys is its connector's.
    const { registry } = bootstrapServer({ document });
    expect(registry.definition("public-bbs")?.connector_config).toEqual({ host: "bbs.example.com", port: 23 });
  });

  it("starts from the ones for Cloudflare Access and for consoles", () => {
    const load = (name: string) => loadServerDocument(join(REPOSITORY, "scripts", `uterm-server.${name}.example.toml`));
    expect(warningsOf(load("cf-access"))).toEqual([]);
    expect(warningsOf(load("vnc-lab")).map(([, message]) => message)).toEqual([
      "auth_mode_header_trusts_identity_headers",
    ]);
  });
});

describe("the README", () => {
  it("names every setting that stops the server", () => {
    const readme = readFileSync(join(import.meta.dirname, "..", "..", "README.md"), "utf8");
    expect(named("refused").filter((name) => !readme.includes(`\`${name}\``))).toEqual([]);
  });
});
