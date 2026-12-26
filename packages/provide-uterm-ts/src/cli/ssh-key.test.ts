//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts ssh-key`: the keys people log in with through a gateway. */

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NoAnswerError } from "../gateway/server-client.ts";
import { parsePublicKey } from "../sshlogin/index.ts";
import { startCommand } from "../testing/command.ts";
import { ALICE, type Key, live, newKey, ROOT, scratch } from "../testing/live-gateway.ts";
import { NOW } from "../testing/served.ts";
import { SSH_KEY_USAGE } from "./ssh-key.ts";

/** What a server is asked; it answers with what is put here, else for itself. */
const wire = vi.hoisted(() => ({ asked: [] as unknown[], answer: undefined as (() => unknown) | undefined }));
vi.mock("../gateway/server-client.ts", async (original) => {
  const real = await original<typeof import("../gateway/server-client.ts")>();
  return {
    ...real,
    ask: async (...given: Parameters<typeof real.ask>) => {
      wire.asked.push(given[1]);
      return wire.answer === undefined ? real.ask(...given) : wire.answer();
    },
  };
});
beforeEach(() => {
  wire.asked = [];
  wire.answer = undefined;
});

/** The commands of somebody who is signed in at a server. */
class Account {
  readonly #url: string;
  readonly #token: string;
  readonly #directory = scratch();

  constructor(url: string, token: string | Record<string, string>) {
    this.#url = url;
    this.#token = join(this.#directory, "token");
    writeFileSync(this.#token, typeof token === "string" ? token : (token.Authorization as string).slice(7));
  }

  file(key: Key, comment = ""): string {
    const path = join(this.#directory, "id.pub");
    writeFileSync(path, `${key.line} ${comment}\n`);
    return path;
  }

  /** What a command says and prints, and its exit code. */
  async #start(argv: readonly string[]) {
    const all = ["ssh-key", ...argv, "--server", this.#url, "--token-file", this.#token];
    const command = startCommand(all, { HOME: this.#directory });
    return { code: await command.code, said: command.said.join("\n"), printed: command.printed.join("\n") };
  }

  async run(...argv: string[]): Promise<string> {
    const { code, said, printed } = await this.#start(argv);
    expect([code, said]).toEqual([0, ""]);
    return printed;
  }

  async fails(...argv: string[]): Promise<string> {
    const { code, said, printed } = await this.#start(argv);
    expect([code, printed]).toEqual([1, ""]);
    expect(said).toMatch(/^uterm-ts ssh-key: /);
    return said.slice("uterm-ts ssh-key: ".length);
  }
}

const fingerprint = (key: Key) => parsePublicKey(key.line).fingerprint;

describe("a person", () => {
  it("adds, sees and removes a key", async () => {
    const at = await live();
    const alice = new Account(at.url, ALICE);
    const key = newKey();
    const known = fingerprint(key);
    expect(await alice.run("list")).toBe("no keys");
    const shown = `${known}  alice on her laptop\n    alice (operator)`;
    expect(await alice.run("add", alice.file(key, " alice on her laptop "))).toBe(shown);
    expect(await alice.run("list")).toBe(shown);
    expect(await at.client.isKnown({ fingerprint: known, address: "192.0.2.7" })).toBe(true);
    expect(await alice.fails("add", alice.file(key))).toBe("this key is registered already");
    expect(await alice.run("remove", known)).toBe(`removed ${known}`);
    expect(await alice.fails("remove", known)).toBe("unknown SSH key");
    // By its file, and with a name of its own: the comment, else that of the file.
    expect(await alice.run("add", alice.file(key))).toContain("  id\n");
    expect(await alice.run("remove", alice.file(key))).toBe(`removed ${known}`);
    expect(await alice.run("add", alice.file(key, "x"), "--name", "work")).toContain("  work\n");
    await alice.run("remove", known);
    expect(await alice.run("add", alice.file(key, "x".repeat(65)))).toContain("  id\n");
  });

  it("adds none for somebody else, unless an admin", async () => {
    const at = await live();
    const [alice, root] = [new Account(at.url, ALICE), new Account(at.url, ROOT)];
    const key = newKey();
    const file = root.file(key, "deploy");
    const given = ["--subject", "deploy-bot", "--role", "viewer", "--days", "30"];
    expect(await alice.fails("add", file, ...given)).toBe("admin role required");
    for (const at of [0, 2, 4]) {
      const some = given.toSpliced(at, 2);
      expect(await root.fails("add", file, ...some)).toBe("a key for somebody else needs --subject, --role and --days");
    }
    const until = new Date((NOW + 30 * 86_400) * 1000).toISOString().slice(0, 10);
    const shown = `${fingerprint(key)}  deploy\n    deploy-bot (viewer), until ${until}`;
    expect(await root.run("add", file, ...given)).toBe(shown);
    expect(await root.run("list")).toBe("no keys");
    expect(await root.run("list", "--all")).toBe(shown);
    expect(await alice.fails("list", "--all")).toBe("admin role required");
  });

  it("keeps the private key", async () => {
    const anybody = new Account("https://127.0.0.1:9", "token");
    const file = join(scratch(), "id");
    writeFileSync(file, newKey().privateKey);
    for (const action of ["add", "remove"]) {
      const said = await anybody.fails(action, file);
      expect(said.startsWith(`${file}: `)).toBe(true);
      expect(said).toContain("private");
    }
    writeFileSync(file, `${newKey().line} ${"x".repeat(20_000)}`);
    expect(await anybody.fails("add", file)).toContain(`${file}: `);
    expect(await anybody.fails("add", `${file}.missing`)).toContain("ENOENT");
    expect(wire.asked).toEqual([]);
  });

  it("finds a key at home", async () => {
    const home = scratch();
    mkdirSync(join(home, ".ssh"));
    const key = newKey();
    writeFileSync(join(home, ".ssh", "id_ed25519.pub"), key.line);
    vi.stubEnv("HOME", home);
    wire.answer = () => ({ status: 200, body: { status: "revoked" } });
    const removed = await new Account("https://h", "t").run("remove", "~/.ssh/id_ed25519.pub");
    vi.unstubAllEnvs();
    expect(removed).toBe(`removed ${fingerprint(key)}`);
    expect(wire.asked).toEqual([
      {
        method: "DELETE",
        url: `https://h/api/ssh-keys/${encodeURIComponent(fingerprint(key))}`,
        authorization: "Bearer t",
      },
    ]);
  });
});

describe("a token", () => {
  it("goes to no unsafe address", async () => {
    for (const url of ["http://uterm.example.com", "ftp://127.0.0.1", "https://h/?x"]) {
      expect(await new Account(url, "token").fails("list")).toMatch(/must be/);
    }
    const nobody = new Account("https://h", "");
    expect(await nobody.fails("list")).toBe("sign in first: give --token or --token-file");
    expect(await nobody.fails("list", "--token", "x", "--ca", "missing")).toContain("ENOENT");
    expect(wire.asked).toEqual([]);
  });

  it("is needed", async () => {
    const command = startCommand(["ssh-key", "list"], { HOME: scratch() });
    expect(await command.code).toBe(1);
    expect(command.said).toEqual(["uterm-ts ssh-key: sign in first: give --token or --token-file"]);
  });

  it.each([
    [404, { detail: "Not Found" }, "this server has no SSH gateway"],
    [502, ["x"], "the server answers 502"],
    [502, null, "the server answers 502"],
    [422, { detail: "a\x1b[2Jb" }, "a[2Jb"],
    [422, { detail: "" }, "the server answers 422"],
    [422, { detail: [{ msg: "x" }] }, "the server answers 422"],
  ])("may not help, and it is said why: %d %j", async (status, body, why) => {
    wire.answer = () => ({ status, body });
    expect(await new Account("https://h/x//", "tok").fails("list")).toBe(why);
    expect(wire.asked).toEqual([{ method: "GET", url: "https://h/x/api/ssh-keys", authorization: "Bearer tok" }]);
  });

  it("says who does not answer, and what else went wrong", async () => {
    for (const [error, why] of [
      [new NoAnswerError(), "https://h does not answer"],
      [new TypeError("broken"), "broken"],
    ] as const) {
      wire.answer = () => {
        throw error;
      };
      expect(await new Account("https://H:443/", "tok").fails("list")).toBe(why);
    }
  });
});

describe("a key in the list", () => {
  it.each([
    [{}, "alice (viewer)"],
    [{ refused: "idle_key" }, "alice (viewer); NOT GOOD until its holder signs in"],
    [{ refused: "expired_key", expires_at: 1_799_999_999 }, "alice (viewer), until 2027-01-15; EXPIRED"],
    [{ refused: "other" }, "alice (viewer); other"],
    [{ tenant_id: "acme", name: "a\x07" }, "alice of acme (viewer)"],
  ])("says whether it is good: %j", async (more, line) => {
    const plain = { fingerprint: "SHA256:x", name: "a", subject_id: "alice", tenant_id: null, role: "viewer" };
    wire.answer = () => ({ status: 200, body: [{ ...plain, expires_at: null, refused: null, ...more }] });
    expect(await new Account("https://h", "t").run("list")).toBe(`SHA256:x  a\n    ${line}`);
  });
});

describe("uterm-ts ssh-key", () => {
  it.each([
    [[], "an action is needed: add, list or remove"],
    [["show"], "an action is needed: add, list or remove"],
    [["add"], "one FILE is needed"],
    [["add", "a", "b"], "one FILE is needed"],
    [["remove"], "one KEY is needed"],
    [["add", "a", "--role", "root"], '--role must be viewer, operator, admin, got "root"'],
    [["add", "a", "--days", "1.5"], '--days must be a whole number, got "1.5"'],
    [["list", "a"], "Unexpected argument"],
  ])("needs what it needs: %j", async (argv, why) => {
    const command = startCommand(["ssh-key", ...argv]);
    expect([await command.code, command.printed]).toEqual([2, []]);
    expect(command.said.join("\n")).toContain(why);
    expect(command.said.join("\n")).toContain(SSH_KEY_USAGE);
  });
});
