//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../../egress/index.ts";
import { buildWebhookSignature } from "../../serverauth/index.ts";
import { loadGolden, must } from "../../testing/golden.ts";
import { type Answer, type Arrived, OutboundWire } from "../../testing/outbound-wire.ts";
import { pamEvent } from "../../testing/pam-login.ts";
import type { WebhookEndpoint } from "../webhook-question.ts";
import { askForOwner, keyIn, ownerIn } from "./owner.ts";

const corpus = loadGolden<{
  secret: string;
  owner_hook: { answer: object; refused: boolean; owner: string | null; visibility: string | null }[];
  ssh_keys: { line: string; fingerprint: string | null }[];
  answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
}>("webhookanswers_golden.json");
const NOW = 1_700_000_000;
const KEY = must(corpus.ssh_keys[0], "a key");

const wire = new OutboundWire(["ops.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const SERVICE: WebhookEndpoint = {
  url: "https://ops.example/owner",
  secret: corpus.secret,
  timeoutS: 5,
  now: () => NOW,
  resolve: async () => ["93.184.216.34"],
  dial: wire.dialler(true),
  ca: wire.ca,
};

/** `body`, signed as of `at`. */
function signed(body: string, at = NOW, secret = corpus.secret): ReturnType<Answer> {
  const signature = buildWebhookSignature(secret, Buffer.from(body), String(at));
  return { body, headers: { "X-Uterm-Signature": signature, "X-Uterm-Timestamp": String(at) } };
}
const nonceOf = ({ body }: Arrived) => JSON.parse(body).nonce as string;
const answering = (answer: object) => (arrived: Arrived) =>
  signed(JSON.stringify({ nonce: nonceOf(arrived), ...answer }));

const ask = (endpoint: Partial<WebhookEndpoint> = {}, event = pamEvent(), adopted = false) =>
  askForOwner({ ...SERVICE, ...endpoint }, "pam-ada-capture-7-88", event, adopted);

describe("the question", () => {
  it("names the login and its keys, and is signed", async () => {
    wire.answer = answering({ owner: "ada@corp", visibility: "private" });
    const sshAuthInfo = [KEY.line, "password", KEY.line, "x", KEY.line];
    const event = pamEvent({ startTicks: 88, sshAuthInfo });
    expect(await ask({}, event, true)).toEqual({ owner: "ada@corp", visibility: "private" });
    const arrived = must(wire.arrived[0], "a question");
    const key = { key_type: "ssh-ed25519", fingerprint: KEY.fingerprint };
    expect(JSON.parse(arrived.body)).toEqual({
      version: 1,
      action: "capture_owner",
      nonce: expect.stringMatching(/^[\w-]{22}$/),
      session_id: "pam-ada-capture-7-88",
      login: { username: "ada", tty: "/dev/pts/3", pid: 7, start_ticks: 88 },
      // Of the first four lines.
      ssh_keys: [key, key],
      adopted: true,
    });
    expect(arrived.headers).toMatchObject({
      "content-type": "application/json",
      "x-uterm-nonce": nonceOf(arrived),
      "x-uterm-timestamp": String(NOW),
      "x-uterm-signature": buildWebhookSignature(corpus.secret, Buffer.from(arrived.body), String(NOW)),
    });
  });

  it("says so when there is no terminal, no start and no key, and is another one each time", async () => {
    wire.answer = answering({});
    expect(await ask({}, pamEvent({ tty: "" }))).toEqual({});
    await ask();
    const [first, second] = wire.arrived.map(({ body }) => JSON.parse(body));
    expect(first).toMatchObject({ login: { tty: null, start_ticks: null }, ssh_keys: [], adopted: false });
    expect(first.nonce).not.toBe(second.nonce);
  });
});

describe("no answer", () => {
  it.each<[string, Answer, Partial<WebhookEndpoint>, string]>([
    ["another status", () => ({ status: 503 }), {}, "status_503"],
    ["nothing signed", () => ({ body: "{}" }), {}, "signature_invalid"],
    ["another secret", ({ body }) => signed(body, NOW, "another"), {}, "signature_invalid"],
    ["an old signature", ({ body }) => signed(body, NOW - 301), {}, "signature_invalid"],
    ["no secret here", ({ body }) => signed(body, NOW, ""), { secret: "" }, "signature_invalid"],
    ["the answer to another question", () => signed('{"nonce": "n", "owner": "eve"}'), {}, "nonce_mismatch"],
    ["an endless wait", () => ({}), { dial: () => new Promise(() => {}), timeoutS: 0.05 }, "timeout"],
    [
      "a refused connection",
      () => ({}),
      { dial: () => Promise.reject(new Error("ECONNREFUSED")) },
      "connection_refused",
    ],
    ["the metadata service", () => ({}), { resolve: async () => ["169.254.169.254"] }, "egress_blocked"],
  ])("is %s", async (_what, answer, endpoint, reason) => {
    wire.answer = answer;
    await expect(ask(endpoint)).rejects.toMatchObject({ reason });
  });

  it.each(corpus.answer_limit.filter(({ webhook }) => webhook === "pam_owner_hook"))(
    "is one of more than a mebibyte: $padded_to",
    async ({ body, padded_to, taken }) => {
      wire.answer = (arrived) => signed(body.replace('"n"', JSON.stringify(nonceOf(arrived))).padEnd(padded_to));
      const asked = ask().then(
        () => true,
        () => false,
      );
      expect(await asked).toBe(taken);
    },
  );
});

describe("an answer", () => {
  const read = (answer: unknown) => ownerIn(Buffer.from(JSON.stringify(answer)), "n");

  it.each(corpus.owner_hook)("is judged as in the reference: $answer", ({ answer, refused, owner, visibility }) => {
    const judged = () => read({ ...answer, nonce: "n" });
    if (refused) {
      expect(judged).toThrow();
    } else {
      const { owner: said = null, visibility: shown = null } = judged();
      expect([said, shown]).toEqual([owner, visibility]);
    }
  });

  it.each([
    [[], "body_not_object"],
    [null, "body_not_object"],
    ["x", "body_not_object"],
    [{}, "nonce_mismatch"],
    [{ nonce: "m" }, "nonce_mismatch"],
    [{ nonce: "n", owner: 1 }, "owner_not_string"],
    [{ nonce: "n", visibility: 1 }, "visibility_not_string"],
    [{ nonce: "n", owner: "share:x:operator" }, "owner_share_prefix"],
    [{ nonce: "n", owner: "" }, "owner_pattern"],
    [{ nonce: "n", owner: "a\n" }, "owner_pattern"],
    [{ nonce: "n", owner: "-a" }, "owner_pattern"],
    [{ nonce: "n", owner: "a".repeat(129) }, "owner_pattern"],
    [{ nonce: "n", visibility: "public" }, "visibility_public"],
    [{ nonce: "n", visibility: "x" }, "visibility_invalid"],
  ])("is refused for a reason: %j", (answer, reason) => {
    expect(() => read(answer)).toThrow(expect.objectContaining({ reason, message: reason }));
  });

  it("changes only what it names", () => {
    expect(read({ nonce: "n", owner: null, visibility: null })).toEqual({});
    expect(read({ nonce: "n", owner: "a".repeat(128) })).toEqual({ owner: "a".repeat(128) });
    expect(read({ nonce: "n", visibility: "operator" })).toEqual({ visibility: "operator" });
  });

  it("is text, and JSON", () => {
    for (const bytes of [Buffer.from("{"), Buffer.from([0x22, 0xff, 0x22])]) {
      expect(() => ownerIn(bytes, "n")).toThrow("body_unparseable");
    }
  });
});

describe("a key", () => {
  it.each(corpus.ssh_keys)("has the fingerprint that OpenSSH gives it: $line", ({ line, fingerprint }) => {
    expect(keyIn(line)?.fingerprint ?? null).toBe(fingerprint);
  });

  it.each([
    ["", "publickey", "password x y", "publickey a =", "publickey a ////", "publickey a AAAA", "publickey a AAAAA"],
    // What it says of itself is another type, or longer than it is.
    ["publickey ssh-rsa AAAAA2Fiag==", "publickey abc AAAA/2FiYw==", "publickey ab AAAAA2FiYw=="],
  ])("is none unless all of it is right", (...lines) => {
    expect(lines.map(keyIn)).toEqual(lines.map(() => undefined));
  });

  it("may have any type that it says itself", () => {
    expect(keyIn("publickey abc AAAAA2FiYw==")?.key_type).toBe("abc");
  });
});
