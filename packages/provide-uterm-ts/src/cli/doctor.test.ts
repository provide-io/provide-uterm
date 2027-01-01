//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { SERVER_PORT } from "../defaults/index.ts";
import {
  checkDevTokenPermissions,
  checkFrontendAssets,
  checkNodeVersion,
  checkPortAvailable,
  checkPtySupport,
  checkServerPackage,
  formatDoctorReport,
  MIN_NODE_MAJOR,
  parseDoctorArgs,
  runDoctor,
  runDoctorChecks,
} from "./doctor.ts";

describe("uterm doctor checks", () => {
  it("checks Node.js version", () => {
    expect(checkNodeVersion().status).toBe("PASS");
    expect(checkNodeVersion(`${MIN_NODE_MAJOR}.0.0`).status).toBe("PASS");
    const fail = checkNodeVersion("18.19.0");
    expect(fail.status).toBe("FAIL");
    expect(fail.detail).toContain("unsupported");
    expect(checkNodeVersion("").status).toBe("FAIL");
  });

  it("checks PTY support and server package", () => {
    expect(checkPtySupport("darwin").status).toBe("PASS");
    expect(checkPtySupport("win32").status).toBe("WARN");
    expect(checkServerPackage().status).toBe("PASS");
  });

  it("checks frontend assets presence", () => {
    const dir = mkdtempSync(join(tmpdir(), "uterm-doctor-fe-"));
    try {
      expect(checkFrontendAssets(undefined, "").status).toBe("WARN");
      expect(checkFrontendAssets(undefined, dir).status).toBe("WARN");
      mkdirSync(join(dir, ".vite"));
      writeFileSync(join(dir, ".vite", "manifest.json"), "{}");
      expect(checkFrontendAssets(undefined, dir).status).toBe("PASS");
      expect(checkFrontendAssets("bad\0path").status).toBe("WARN");
      const present = join(dir, "vite-manifest.json");
      writeFileSync(present, "{}");
      expect(checkFrontendAssets(undefined, dir).status).toBe("PASS");
      expect(checkFrontendAssets(present).status).toBe("PASS");
      expect(checkFrontendAssets(join(dir, "missing.html")).status).toBe("WARN");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("checks port availability on loopback", async () => {
    const free = await checkPortAvailable(0, "127.0.0.1");
    expect(free.status).toBe("PASS");
    expect(free.detail).toContain("is available");

    const blocker = createServer();
    const port = await new Promise<number>((resolve, reject) => {
      blocker.once("error", reject);
      blocker.listen(0, "127.0.0.1", () => {
        const addr = blocker.address();
        resolve(typeof addr === "object" && addr !== null ? addr.port : 0);
      });
    });
    try {
      const busy = await checkPortAvailable(port, "127.0.0.1");
      expect(busy.status).toBe("WARN");
      expect(busy.detail).toContain("in use");
    } finally {
      await new Promise<void>((resolve) => blocker.close(() => resolve()));
    }
  });

  it("checks dev-token file permissions", () => {
    const dir = mkdtempSync(join(tmpdir(), "uterm-doctor-tok-"));
    try {
      const missing = join(dir, "dev_token");
      const missingRes = checkDevTokenPermissions(missing);
      expect(missingRes.status).toBe("PASS");
      expect(missingRes.detail).toContain("not present");

      writeFileSync(missing, "tok");
      chmodSync(missing, 0o600);
      const tight = checkDevTokenPermissions(missing);
      expect(tight.status).toBe("PASS");
      expect(tight.detail).toContain("mode 0600");

      chmodSync(missing, 0o644);
      const loose = checkDevTokenPermissions(missing);
      expect(loose.status).toBe("WARN");
      expect(loose.detail).toContain("chmod 600");

      const statFail = checkDevTokenPermissions(missing, () => {
        const err = new Error("permission denied") as NodeJS.ErrnoException;
        err.code = "EACCES";
        throw err;
      });
      expect(statFail.status).toBe("WARN");
      expect(statFail.detail).toContain("cannot stat");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("uterm doctor CLI", () => {
  it.each([
    ["26.0.0", true],
    ["18.0.0", false],
  ] as const)("emits machine-readable checks for Node %s", async (nodeVersion, ok) => {
    const result = await runDoctor(["--json", "--port", "0"], {
      nodeVersion,
      checkFrontend: () => ({ name: "frontend", status: "WARN", detail: "absent" }),
      statFile: () => ({ mode: 0o600 }),
    });
    expect(result.exitCode).toBe(ok ? 0 : 1);
    expect(result.stderr).toBe("");
    const names = ["runtime", "pty", "server", "frontend", "port", "dev-token"];
    expect(result.checks).toHaveLength(names.length);
    expect(JSON.parse(result.stdout)).toEqual({
      ok,
      checks: result.checks.map(({ status, detail }, i) => ({ name: names[i], status, message: detail })),
    });
    expect(result.stdout).toBe(`${JSON.stringify(JSON.parse(result.stdout))}\n`);
  });

  it("formats report table aligned by check name", () => {
    expect(formatDoctorReport([])).toBe("");
    const report = formatDoctorReport([
      { name: "node", status: "PASS", detail: "ok" },
      { name: "dev-token", status: "WARN", detail: "loose" },
    ]);
    expect(report).toBe("[PASS] node       ok\n[WARN] dev-token  loose");
  });

  it("parses --port flag and rejects invalid arguments", () => {
    expect(parseDoctorArgs([])).toEqual({ port: SERVER_PORT, json: false });
    expect(parseDoctorArgs(["--port", "9000"])).toEqual({ port: 9000, json: false });
    expect(parseDoctorArgs(["--port=8781"])).toEqual({ port: 8781, json: false });
    expect(() => parseDoctorArgs(["--port"])).toThrow("missing value for --port");
    expect(() => parseDoctorArgs(["--port", "abc"])).toThrow("invalid --port");
    expect(() => parseDoctorArgs(["--port", "70000"])).toThrow("invalid --port");
    expect(() => parseDoctorArgs(["--nope"])).toThrow("unknown argument: --nope");
  });

  it("runs all checks and returns exitCode 0 unless any check FAILs", async () => {
    const defaultChecks = await runDoctorChecks();
    expect(defaultChecks).toHaveLength(6);
    const checks = await runDoctorChecks({ port: 0 });
    expect(checks.map((c) => c.name)).toEqual(["node", "pty", "server", "frontend", "port", "dev-token"]);

    const passRun = await runDoctor(["--port", "0"], {
      checkFrontend: () => ({ name: "frontend", status: "WARN", detail: "absent" }),
      statFile: () => ({ mode: 0o600 }),
      tokenPath: "/tmp/uterm-fake-token",
    });
    expect(passRun.exitCode).toBe(0);
    expect(passRun.stderr).toBe("");
    expect(passRun.stdout).toContain("[PASS] node");
    expect(passRun.stdout).toContain("[WARN] frontend");

    const failRun = await runDoctor([], {
      nodeVersion: "18.0.0",
      checkPort: async () => ({ name: "port", status: "PASS", detail: "ok" }),
      statFile: () => ({ mode: 0o600 }),
      tokenPath: "/tmp/uterm-fake-token",
    });
    expect(failRun.exitCode).toBe(1);
    expect(failRun.stdout).toContain("[FAIL] node");

    const badArgs = await runDoctor(["--unknown"]);
    expect(badArgs.exitCode).toBe(2);
    expect(badArgs.stderr).toContain("unknown argument");
  });
});
