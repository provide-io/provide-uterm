//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm open` — open the local `/app/` dashboard with a one-time login ticket.
 *
 * Port of `provide.uterm.cli.open_browser`. Mints a single-use loopback ticket
 * via `POST /auth/ticket` and optionally opens the browser to `/app/?ticket=<t>`.
 */

import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { SERVER_HOST, SERVER_PORT } from "../defaults/index.ts";
import { isLoopbackPeer } from "../server/login-tickets.ts";

/** Default loopback base URL for `uterm open`. */
export const DEFAULT_OPEN_URL = `http://${SERVER_HOST}:${SERVER_PORT}`;

/** Error raised when `POST /auth/ticket` responds with a non-2xx HTTP status. */
export class TicketHttpError extends Error {
  readonly status: number;

  constructor(status: number) {
    super(`HTTP ${status}`);
    this.name = "TicketHttpError";
    this.status = status;
  }
}

/** Error raised when `uterm open` rejects invalid URL or response payloads. */
export class TicketValidationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "TicketValidationError";
  }
}

/** Parsed arguments for `uterm open [--url ...] [--token ...] [--no-browser]`. */
export interface OpenArgs {
  url: string;
  token?: string | undefined;
  noBrowser: boolean;
}

/** Injectable side effects for `uterm open`. */
export interface OpenEnvironment {
  readDevToken?: (() => string | undefined) | undefined;
  fetch?: typeof fetch | undefined;
  openBrowser?: ((url: string) => void) | undefined;
}

/** Result of running `uterm open`. */
export interface OpenCommandResult {
  exitCode: number;
  stdout: string;
  stderr: string;
}

/** Resolve the dev-token path with caller-precedence -> `UTERM_DEV_TOKEN_PATH` -> `~/.cache/uterm/dev_token`. */
export function resolveDevTokenPath(
  explicit?: string | null,
  env: Readonly<Record<string, string | undefined>> = process.env,
): string {
  if (explicit !== undefined && explicit !== null && explicit !== "") {
    return explicit;
  }
  const fromEnv = env.UTERM_DEV_TOKEN_PATH;
  if (fromEnv !== undefined && fromEnv !== "") {
    return fromEnv;
  }
  return join(homedir(), ".cache", "uterm", "dev_token");
}

/** Read the dev token from disk, or return `undefined` when absent or blank. */
export function readDevToken(
  tokenPath?: string | null,
  env: Readonly<Record<string, string | undefined>> = process.env,
): string | undefined {
  const path = resolveDevTokenPath(tokenPath, env);
  try {
    const content = readFileSync(path, "utf8").trim();
    return content !== "" ? content : undefined;
  } catch {
    return undefined;
  }
}

/** Compute the platform-specific command and arguments to open a URL in the default browser. */
export function browserLaunchCommand(
  url: string,
  platform: NodeJS.Platform = process.platform,
): { command: string; args: string[] } {
  if (platform === "darwin") {
    return { command: "open", args: [url] };
  }
  if (platform === "win32") {
    return { command: "rundll32.exe", args: ["url.dll,FileProtocolHandler", url] };
  }
  return { command: "xdg-open", args: [url] };
}

/** Launch the system browser detached without blocking the CLI process. */
export function openSystemBrowser(url: string, spawner: typeof spawn = spawn): void {
  const { command, args } = browserLaunchCommand(url);
  const child = spawner(command, args, { detached: true, stdio: "ignore" });
  child.once("error", () => {
    /* The printed URL is still available. */
  });
  child.unref();
}

function containsControl(value: string): boolean {
  return [...value].some((ch) => ch.charCodeAt(0) < 32 || ch.charCodeAt(0) === 127);
}

/** POST `/auth/ticket` on a loopback server and return the full one-time login URL. */
export async function requestLoginTicket(
  baseUrl: string,
  token: string,
  fetchImpl: typeof fetch = fetch,
): Promise<string> {
  let parsed: URL;
  try {
    parsed = new URL(baseUrl);
  } catch {
    throw new TicketValidationError(`uterm open only supports loopback server URLs`);
  }
  if (
    (parsed.protocol !== "http:" && parsed.protocol !== "https:") ||
    !isLoopbackPeer(parsed.hostname) ||
    /[@?#\\]/.test(baseUrl) ||
    containsControl(baseUrl)
  ) {
    throw new TicketValidationError(`uterm open only supports loopback server URLs`);
  }
  const root = baseUrl.replace(/\/+$/, "");
  const response = await fetchImpl(`${root}/auth/ticket`, {
    method: "POST",
    redirect: "manual",
    headers: {
      Authorization: `Bearer ${token}`,
      "User-Agent": "uterm-open/1.0",
    },
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) {
    await response.body?.cancel();
    throw new TicketHttpError(response.status);
  }
  const reader = response.body?.getReader();
  if (!reader) throw new TicketValidationError("server response missing ticket url");
  const data = new Uint8Array(4096);
  let size = 0;
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      if (size + value.byteLength > data.byteLength) throw new TicketValidationError("ticket response too large");
      data.set(value, size);
      size += value.byteLength;
    }
  } finally {
    await reader.cancel();
  }
  let payload: unknown;
  try {
    payload = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(data.subarray(0, size)));
  } catch {
    throw new TicketValidationError("invalid ticket response");
  }
  const relUrl = typeof payload === "object" && payload !== null && "url" in payload ? payload.url : undefined;
  if (
    typeof relUrl !== "string" ||
    !relUrl.startsWith("/") ||
    relUrl.startsWith("//") ||
    relUrl.includes("\\") ||
    containsControl(relUrl)
  ) {
    throw new TicketValidationError("server response missing ticket url");
  }
  return `${root}${relUrl}`;
}

/** Parse CLI arguments for `uterm open [--url ...] [--token ...] [--no-browser]`. */
export function parseOpenArgs(argv: readonly string[]): OpenArgs {
  let url = DEFAULT_OPEN_URL;
  let token: string | undefined;
  let noBrowser = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i] as string;
    if (arg === "--url") {
      const next = argv[i + 1];
      if (next === undefined) {
        throw new Error("missing value for --url");
      }
      url = next;
      i += 1;
    } else if (arg.startsWith("--url=")) {
      url = arg.slice("--url=".length);
    } else if (arg === "--token") {
      const next = argv[i + 1];
      if (next === undefined) {
        throw new Error("missing value for --token");
      }
      token = next;
      i += 1;
    } else if (arg.startsWith("--token=")) {
      token = arg.slice("--token=".length);
    } else if (arg === "--no-browser") {
      noBrowser = true;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }

  return { url, token, noBrowser };
}

/** Execute `uterm open` — mint a one-time ticket and optionally open the browser. */
export async function runOpen(
  argv: readonly string[] = [],
  environment: OpenEnvironment = {},
): Promise<OpenCommandResult> {
  let args: OpenArgs;
  try {
    args = parseOpenArgs(argv);
  } catch (error) {
    return { exitCode: 2, stdout: "", stderr: `error: ${(error as Error).message}\n` };
  }

  const readToken = environment.readDevToken ?? readDevToken;
  const fetchImpl = environment.fetch ?? fetch;
  const opener = environment.openBrowser ?? openSystemBrowser;
  const token = (args.token !== undefined ? args.token.trim() : "") || (readToken() ?? "");
  if (token === "") {
    return {
      exitCode: 1,
      stdout: "",
      stderr: "error: no dev token found; start `uterm server` or pass --token\n",
    };
  }

  let loginUrl: string;
  try {
    loginUrl = await requestLoginTicket(args.url, token, fetchImpl);
  } catch (error) {
    if (error instanceof TicketValidationError) {
      return { exitCode: 1, stdout: "", stderr: `error: ${error.message}\n` };
    }
    if (error instanceof TicketHttpError) {
      return {
        exitCode: 1,
        stdout: "",
        stderr: `error: ticket request failed (HTTP ${error.status})\n`,
      };
    }
    return {
      exitCode: 1,
      stdout: "",
      stderr: `error: cannot reach server\n`,
    };
  }

  if (!args.noBrowser) {
    opener(loginUrl);
  }
  return { exitCode: 0, stdout: `${loginUrl}\n`, stderr: "" };
}
