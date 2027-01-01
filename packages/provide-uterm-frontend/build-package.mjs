//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { copyFile, readFile, writeFile } from "node:fs/promises";
import { build } from "vite";

const pkg = JSON.parse(await readFile("package.json", "utf8"));
const entries = {
  public: "public",
  "connection-events": "connection-events",
  deckmux: "app/deckmux/deckmux",
  "session-element": "session-element",
  "terminal-element": "terminal-element",
  xterm: "xterm",
};

// Build only the library. The dashboard, server assets and testing tools are
// deliberately outside the published package.
await build({
  configFile: false,
  build: {
    outDir: "dist",
    lib: {
      entry: Object.fromEntries(Object.entries(entries).map(([name, path]) => [name, `src/${path}.ts`])),
      formats: ["es"],
      fileName: (_, name) => `${name}.js`,
    },
    rollupOptions: {
      external: [/^lit(?:\/|$)/, /^@xterm\//, "@provide-io/telemetry"],
    },
  },
});

const manifest = {
  name: pkg.name,
  version: pkg.version,
  type: "module",
  description: "uTerm custom elements for embedding a live terminal or collaborative session",
  license: "AGPL-3.0-or-later",
  types: "./types/public.d.ts",
  exports: {
    ...Object.fromEntries(Object.entries(entries).map(([name, path]) => [
      name === "public" ? "." : `./${name}`,
      { types: `./types/${path}.d.ts`, import: `./${name}.js` },
    ])),
    "./terminal.css": "./terminal.css",
  },
  dependencies: { lit: pkg.dependencies.lit, "@provide-io/telemetry": pkg.dependencies["@provide-io/telemetry"] },
  peerDependencies: { "@xterm/xterm": "^6.0.0", "@xterm/addon-fit": "^0.11.0" },
};

await Promise.all([
  writeFile("dist/package.json", JSON.stringify(manifest, null, 2) + "\n"),
  copyFile("EMBED.md", "dist/README.md"),
  copyFile("static/terminal.css", "dist/terminal.css"),
  copyFile("static/uterm-ui.css", "dist/uterm-ui.css"),
]);
