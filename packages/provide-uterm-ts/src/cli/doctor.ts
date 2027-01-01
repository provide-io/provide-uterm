//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm doctor` — environment and installation diagnostics.
 *
 * Port of `provide.uterm.cli.doctor`. Checks Node.js runtime version, PTY
 * support, server package readiness, built frontend assets, default port
 * availability, and dev-token file permissions. Exits 0 unless a required
 * dependency is broken.
 */

import { statSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { SERVER_HOST, SERVER_PORT } from "../defaults/index.ts";
import { SERVER_VERSION } from "../server/bootstrap.ts";
import { resolveDevTokenPath } from "./open.ts";

/** Minimum supported Node.js major version (matches `package.json` engines). */
export const MIN_NODE_MAJOR = 26;

/** Status of a single diagnostic check. */
export type CheckStatus = "PASS" | "WARN" | "FAIL";

/** Result of a single diagnostic check. */
export interface DoctorCheck {
  readonly name: string;
  readonly status: CheckStatus;
  readonly detail: string;
}

/** Parsed arguments for `uterm doctor [--port PORT] [--json]`. */
export interface DoctorArgs {
  port: number;
  json: boolean;
}

/** Injectable probes for `runDoctorChecks`. */
export interface DoctorEnvironment {
  nodeVersion?: string | undefined;
  checkPty?: (() => DoctorCheck) | undefined;
  checkServer?: (() => DoctorCheck) | undefined;
  checkFrontend?: (() => DoctorCheck) | undefined;
  checkPort?: ((port: number, host: string) => Promise<DoctorCheck>) | undefined;
  tokenPath?: string | undefined;
  statFile?: ((path: string) => { mode: number }) | undefined;
}

/** Result of running `uterm doctor`. */
export interface DoctorCommandResult {
  exitCode: number;
  stdout: string;
  stderr: string;
  checks: DoctorCheck[];
}

/** Check Node.js runtime version against {@link MIN_NODE_MAJOR}. */
export function checkNodeVersion(version: string = process.versions.node): DoctorCheck {
  const major = Number.parseInt(version.split(".")[0] as string, 10);
  if (major >= MIN_NODE_MAJOR) {
    return { name: "node", status: "PASS", detail: `Node.js ${version} (>= ${MIN_NODE_MAJOR})` };
  }
  return {
    name: "node",
    status: "FAIL",
    detail: `Node.js ${version} is unsupported; requires >= ${MIN_NODE_MAJOR}`,
  };
}

/** Check whether PTY support is available in this environment. */
export function checkPtySupport(platform: NodeJS.Platform = process.platform): DoctorCheck {
  if (platform === "win32") {
    return { name: "pty", status: "WARN", detail: "POSIX PTY unavailable on win32" };
  }
  return { name: "pty", status: "PASS", detail: "POSIX PTY support available" };
}

/** Check that the TypeScript server package is loaded and ready. */
export function checkServerPackage(): DoctorCheck {
  return { name: "server", status: "PASS", detail: `provide-uterm-ts ${SERVER_VERSION} (node:http ready)` };
}

/** Check whether built frontend assets are present on disk. */
export function checkFrontendAssets(manifestPath?: string, dir = process.env.UTERM_FRONTEND_DIR): DoctorCheck {
  const paths =
    manifestPath !== undefined
      ? [manifestPath]
      : dir
        ? [join(dir, "vite-manifest.json"), join(dir, ".vite", "manifest.json")]
        : [];
  try {
    if (paths.some((path) => statSync(path, { throwIfNoEntry: false })?.isFile())) {
      return { name: "frontend", status: "PASS", detail: "built frontend assets present" };
    }
  } catch {
    return { name: "frontend", status: "WARN", detail: "cannot inspect frontend assets" };
  }
  return {
    name: "frontend",
    status: "WARN",
    detail: "no Vite manifest in UTERM_FRONTEND_DIR (API-only mode still works)",
  };
}

/** Check whether `host:port` is available to bind. */
export function checkPortAvailable(port: number, host: string = SERVER_HOST): Promise<DoctorCheck> {
  return new Promise<DoctorCheck>((resolve) => {
    const server = createServer();
    server.once("error", (error: NodeJS.ErrnoException) => {
      resolve({
        name: "port",
        status: "WARN",
        detail: `${host}:${port} in use (${error.message})`,
      });
    });
    server.listen(port, host, () => {
      server.close(() => {
        resolve({
          name: "port",
          status: "PASS",
          detail: `${host}:${port} is available`,
        });
      });
    });
  });
}

/** Check dev-token file permissions (warns if group/other bits are set). */
export function checkDevTokenPermissions(
  explicitPath?: string | null,
  statFile: (path: string) => { mode: number } = statSync,
): DoctorCheck {
  const path = resolveDevTokenPath(explicitPath);
  let mode: number;
  try {
    mode = statFile(path).mode & 0o7777;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT") {
      return {
        name: "dev-token",
        status: "PASS",
        detail: `${path} not present (created on \`uterm server\` start)`,
      };
    }
    return {
      name: "dev-token",
      status: "WARN",
      detail: `cannot stat ${path}: ${(error as Error).message}`,
    };
  }
  const octal = mode.toString(8).padStart(4, "0");
  if ((mode & 0o077) !== 0) {
    return {
      name: "dev-token",
      status: "WARN",
      detail: `${path} has mode ${octal}; tighten with \`chmod 600 ${path}\``,
    };
  }
  return { name: "dev-token", status: "PASS", detail: `${path} (mode ${octal})` };
}

/** Run all `uterm doctor` checks and return their results. */
export async function runDoctorChecks(
  options: { port?: number | undefined; env?: DoctorEnvironment | undefined } = {},
): Promise<DoctorCheck[]> {
  const port = options.port ?? SERVER_PORT;
  const env = options.env ?? {};
  const portCheck = env.checkPort ?? checkPortAvailable;
  return [
    checkNodeVersion(env.nodeVersion),
    (env.checkPty ?? checkPtySupport)(),
    (env.checkServer ?? checkServerPackage)(),
    (env.checkFrontend ?? checkFrontendAssets)(),
    await portCheck(port, SERVER_HOST),
    checkDevTokenPermissions(env.tokenPath, env.statFile),
  ];
}

/** Format diagnostic checks into a concise PASS/WARN/FAIL table. */
export function formatDoctorReport(checks: readonly DoctorCheck[]): string {
  const nameWidth = checks.length > 0 ? Math.max(...checks.map((c) => c.name.length)) : 8;
  return checks.map((c) => `[${c.status.padEnd(4)}] ${c.name.padEnd(nameWidth)}  ${c.detail}`).join("\n");
}

/** Parse CLI arguments for `uterm doctor [--port PORT] [--json]`. */
export function parseDoctorArgs(argv: readonly string[]): DoctorArgs {
  let port = SERVER_PORT;
  let json = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i] as string;
    if (arg === "--json") {
      json = true;
      continue;
    }
    let rawPort: string | undefined;
    if (arg === "--port") {
      rawPort = argv[i + 1];
      if (rawPort === undefined) {
        throw new Error("missing value for --port");
      }
      i += 1;
    } else if (arg.startsWith("--port=")) {
      rawPort = arg.slice("--port=".length);
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
    const parsed = Number(rawPort);
    if (!/^[0-9]+$/.test(rawPort) || !Number.isInteger(parsed) || parsed < 0 || parsed > 65535) {
      throw new Error(`invalid --port: ${rawPort}`);
    }
    port = parsed;
  }
  return { port, json };
}

/** Execute `uterm doctor` and exit 0 unless a required check failed. */
export async function runDoctor(argv: readonly string[] = [], env?: DoctorEnvironment): Promise<DoctorCommandResult> {
  let args: DoctorArgs;
  try {
    args = parseDoctorArgs(argv);
  } catch (error) {
    return {
      exitCode: 2,
      stdout: "",
      stderr: `error: ${(error as Error).message}\n`,
      checks: [],
    };
  }
  const checks = await runDoctorChecks({ port: args.port, env });
  const exitCode = checks.some((c) => c.status === "FAIL") ? 1 : 0;
  const report = args.json
    ? JSON.stringify({
        ok: exitCode === 0,
        checks: checks.map(({ name, status, detail }) => ({
          name: name === "node" ? "runtime" : name,
          status,
          message: detail,
        })),
      })
    : formatDoctorReport(checks);
  return {
    exitCode,
    stdout: `${report}\n`,
    stderr: "",
    checks,
  };
}
