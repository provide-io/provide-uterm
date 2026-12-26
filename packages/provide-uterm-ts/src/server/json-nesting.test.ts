//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** JSON from outside is checked for its nesting before it is parsed, wherever it comes in. */

import { createHmac } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { parseRecord } from "../capturestate/index.ts";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import { clearEgressCache } from "../egress/index.ts";
import { parsePamEvent } from "../pty/index.ts";
import { LocalFileRecordingStore } from "../recording/index.ts";
import { rawBytesFromLog, replayLogText } from "../replay/index.ts";
import { webhookAllows } from "../serverauth/index.ts";
import { castFrames } from "../shell/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, bearer, NOW, serve } from "../testing/served.ts";
import { decodeControl } from "../tunnel/index.ts";
import { AuditLog } from "./audit-log.ts";
import { WebhookInputPolicyGate } from "./input-policy.ts";
import { KeySet } from "./key-set.ts";
import { ownerIn } from "./pam/owner.ts";
import { Relay } from "./pam/relay.ts";
import { WebhookRecordingStore } from "./recording-webhook.ts";
import { SessionHub } from "./session-hub.ts";
import { WebhookIdentity } from "./webhook-identity.ts";
import { answerTo } from "./webhook-question.ts";
import { httpMessage } from "./ws/tunnel-socket.ts";

/** What a door is given: the fields that make it answer, and one more that nests. */
interface Door {
  fields: Record<string, unknown>;
  /** The field that nests. */
  nests?: string;
  /** What comes of the text. Never why, which is each parser's own. */
  answers: (text: string) => unknown;
}

const wire = new OutboundWire(["ops.example"]);
const OUTBOUND = { resolve: async () => ["93.184.216.34"], dial: wire.dialler(true), ca: wire.ca };
const URL_ = "https://ops.example/";
const SERVICE = { ...OUTBOUND, url: URL_, timeoutS: 30, now: () => NOW };

let directory: string;
beforeAll(async () => {
  directory = mkdtempSync(join(tmpdir(), "uterm-nesting-"));
  await wire.listen();
});
afterAll(async () => {
  await wire.close();
  rmSync(directory, { recursive: true, force: true });
});
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const base64 = (text: string) => Buffer.from(text).toString("base64url");

/** The status a caller with a token of these two texts is answered with. */
async function admitted(header: string, claims: string): Promise<number> {
  const signed = `${base64(header)}.${base64(claims)}`;
  const signature = createHmac("sha256", JWT_SECRET).update(signed).digest("base64url");
  const token = { Authorization: `Bearer ${signed}.${signature}` };
  return (await ask(serve([]), "GET", "/api/sessions", undefined, token)).status;
}

const HEADER = { alg: "HS256", typ: "JWT" };
const CLAIMS = { sub: "ada", roles: ["admin"], iss: "provide-uterm", aud: "provide-uterm-server", exp: NOW + 60 };

/** Have the service answer `text`, and ask for what is made of it. */
const said =
  (then: () => Promise<unknown>) =>
  (text: string): Promise<unknown> => {
    wire.answer = () => ({ body: text });
    return then().catch(() => "refused");
  };

function identity(): WebhookIdentity {
  const { logger } = recording();
  return new WebhookIdentity({
    ...SERVICE,
    secret: "",
    forwardHeaders: new Set(),
    forwardCookies: new Set(),
    requireSignedResponse: false,
    requireResponseNonce: false,
    audit: new AuditLog(logger),
    logger,
  });
}

const post = async (path: string, text: string, headers = ADMIN) => {
  const auth = { ...JWT_AUTH, api_keys_enabled: true };
  const { status, body } = await ask(serve([{ session_id: "s1" }], { auth }), "POST", path, text, headers);
  return [status, body.detail ?? body.error];
};

const bytes = (text: string) => new TextEncoder().encode(text);

const DOORS: Record<string, Door> = {
  "a request for an object": {
    fields: { name: "k", scopes: ["viewer"] },
    answers: (text) => post("/api/keys", text, bearer("ada", ["admin"], "acme")),
  },
  "a request for anything": {
    fields: { protocol: "memory" },
    nests: "config",
    answers: (text) => post("/api/graphical-targets", text, bearer("ada", ["admin"], "acme")),
  },
  "a request about a lease": {
    fields: { input_mode: "open" },
    answers: (text) => post("/worker/s1/input_mode", text),
  },
  "a request about viewers": {
    fields: {},
    nests: "subject",
    answers: (text) => post("/api/sessions/s1/viewers/revoke", text),
  },
  "the header of a token": { fields: HEADER, answers: (text) => admitted(text, JSON.stringify(CLAIMS)) },
  "the claims of a token": { fields: CLAIMS, answers: (text) => admitted(JSON.stringify(HEADER), text) },
  "an issuer's keys": {
    fields: { keys: [{ kty: "oct", k: "c2lnbmVkLXdpdGgtdGhpcw", kid: "k1" }] },
    answers: said(async () => (await new KeySet({ ...OUTBOUND, url: URL_ }).key("k1")).id),
  },
  "an identity service": {
    fields: { subject_id: "ada", roles: ["admin"] },
    answers: said(async () => (await identity().principal({ headers: new Headers() })).subject_id),
  },
  "an input policy": {
    fields: { action: "allow" },
    answers: said(async () => {
      const context = {
        workerId: "w1",
        clientId: "ada",
        tenantId: null,
        sessionTenantId: null,
        role: "admin",
        action: "input",
        metadata: {},
      } as const;
      return (await new WebhookInputPolicyGate(SERVICE).interceptInput("ls", context)).action;
    }),
  },
  "a service that is asked": {
    fields: { allow: true },
    answers: said(async () => (await answerTo({ ...SERVICE, secret: null }, {})).allow),
  },
  "a service that keeps recordings": {
    fields: { exists: true },
    answers: said(async () => {
      const { logger } = recording();
      const store = new WebhookRecordingStore({ ...SERVICE, secret: null, logger, onMetric: () => undefined });
      return (await store.recordingMeta("s1")).exists;
    }),
  },
  "a decision": { fields: { allow: true }, answers: webhookAllows },
  "a recording": {
    fields: { ts: 1, event: "read" },
    nests: "data",
    answers: async (text) => {
      writeFileSync(join(directory, "s1.jsonl"), `${text}\n`);
      return (await new LocalFileRecordingStore(directory).getEntries("s1")).length;
    },
  },
  "the start of a recording that goes on": {
    fields: { ts: 1, event: "log_start", data: { instance: "one" } },
    answers: async (text) => {
      writeFileSync(join(directory, "s2.jsonl"), `${text}\n`, { mode: 0o600 });
      const store = new LocalFileRecordingStore(directory);
      await store.startSession("s2", { instance: "one" });
      await store.endSession("s2");
      return (await store.getEntries("s2")).length > 2;
    },
  },
  "a log that is made a stream": {
    fields: { event: "read", data: { raw_bytes_b64: "aGk=" } },
    answers: async (text) => said(async () => rawBytesFromLog(text).length)(""),
  },
  "a log that is played": {
    fields: { event: "read", data: { screen: "hi" } },
    answers: async (text) => {
      const output: string[] = [];
      await replayLogText(text, { write: (one: string) => void output.push(one), sleep: async () => {} });
      return output.length;
    },
  },
  "the header of a cast": {
    fields: { version: 2 },
    answers: (text) => castFrames(bytes(`${text}\n[0, "o", "a"]`), 1).catch(() => "refused"),
  },
  "the owner of a login": {
    fields: { nonce: "n", owner: "ada" },
    answers: (text) =>
      attempt(
        () => ownerIn(bytes(text), "n"),
        () => "refused",
      ),
  },
  "a tunnel for a login": {
    fields: { ws_endpoint: "wss://ops.example/t", worker_token: "t" },
    answers: async (text) => {
      wire.answer = ({ target }) => ({ body: target.endsWith("/tunnels") ? text : "" });
      const relay = new Relay({ ...OUTBOUND, url: URL_, token: "t" }, new SessionHub());
      await relay.bridge("s1", "s1", false).catch(() => undefined);
      return wire.arrived.at(-1)?.target;
    },
  },
  "a login": {
    fields: { event: "open", username: "ada", tty: "/dev/pts/1", pid: 7 },
    answers: (text) => parsePamEvent(bytes(text))?.username,
  },
};

/** The text of `fields` with one more, whose value makes the whole nest `levels` deep. */
function nesting({ fields, nests = "extra" }: Door, levels: number): string {
  const lists = levels - 2;
  const written = JSON.stringify({ ...fields, [nests]: {} });
  return `${written.slice(0, -2)}"deep":${"[".repeat(lists)}${"]".repeat(lists)}}}`.replace(`{"deep":}`, "{}");
}

describe.each(Object.entries(DOORS))("%s", (_name, door) => {
  it("may nest 64 levels deep", async () => {
    expect(await door.answers(nesting(door, 64))).toEqual(await door.answers(nesting(door, 2)));
  });

  it.each([65, 5000, 200_000])("is no JSON at %i levels", async (levels) => {
    expect(await door.answers(nesting(door, levels))).toEqual(await door.answers(nesting(door, 3).slice(0, -1)));
  });
});

interface Row {
  door: string;
  before: string;
  after: string;
  lists: number;
  result: unknown;
  malformed: unknown;
  secret?: string;
  header?: string;
  claims?: string;
  method?: string;
  path?: string;
}
const CORPUS = loadGolden<{ doors: Row[] }>("jsonnesting_golden.json").doors;

/** Whether whoever comes with a token of these two texts, which is alice's, is let in. */
async function subject({ secret = "", header = "", claims = "" }: Partial<Row>): Promise<string | null> {
  const signed = `${base64(header)}.${base64(claims)}`;
  const signature = createHmac("sha256", secret).update(signed).digest("base64url");
  const auth = { ...JWT_AUTH, jwt_public_key_pem: secret, jwt_algorithms: ["HS256"] };
  const token = { Authorization: `Bearer ${signed}.${signature}` };
  return (await ask(serve([], { auth }), "GET", "/api/sessions", undefined, token)).status === 200 ? "alice" : null;
}

/** What an attempt gives, or what is made of how it failed. */
async function attempt(give: () => unknown, failed: (message: string) => unknown): Promise<unknown> {
  try {
    return await give();
  } catch (error) {
    return failed((error as Error).message);
  }
}

const TYPED = (type: unknown) => ({ type });
const sent = async (text: string, { method, path }: Row) =>
  (await ask(serve([{ session_id: "s1" }]), method as string, path as string, text)).status;
const cast = (text: string) =>
  attempt(
    async () => ({ frames: await castFrames(bytes(text), 10) }),
    (message) => ({ error: message.split(":")[0] }),
  );

/** What each door that this server has makes of a text. */
const OF_THE_CORPUS: Record<string, (text: string, row: Row) => unknown> = {
  control_frame: (text) =>
    attempt(
      () => ({
        frames: new ControlFrameDecoder().feed(`\x10\x02${text.length.toString(16).padStart(8, "0")}:${text}`).length,
      }),
      (error) => ({ error }),
    ),
  tunnel_control: (text) =>
    attempt(
      () => TYPED(decodeControl(bytes(text)).type),
      (error) => ({ error }),
    ),
  tunnel_http: (text) =>
    attempt(
      () => TYPED(httpMessage(bytes(text)).type),
      () => null,
    ),
  token_header: (header, row) => subject({ ...row, header }),
  token_claims: (claims, row) => subject({ ...row, claims }),
  body_session: sent,
  body_input_mode: sent,
  body_pam_event: sent,
  owner_hook: (text) =>
    attempt(
      () => ownerIn(bytes(text), "n"),
      (error) => ({ error }),
    ),
  policy_webhook: webhookAllows,
  jwks: (text) => {
    wire.answer = () => ({ body: text });
    return new KeySet({ ...OUTBOUND, url: URL_ }).key("k").then(
      () => 1,
      () => null,
    );
  },
  pam_notify_line: (text) => parsePamEvent(bytes(text))?.username ?? null,
  capture_record: (text) =>
    attempt(
      () => parseRecord(bytes(text), "one", "live"),
      (error) => ({ error }),
    ),
  recording: async (text) => {
    writeFileSync(join(directory, "s3.jsonl"), text);
    return (await new LocalFileRecordingStore(directory).getEntries("s3")).map(({ event }) => event);
  },
  cast_header: cast,
  cast_event: cast,
};

/** The manager's, and the identity service, whose answer has a signature that is asked above. */
const ELSEWHERE = ["identity_webhook", "spawn_policy_webhook"];

describe("the doors of the reference", () => {
  it("are all here, or known to be elsewhere", () => {
    expect([...new Set(CORPUS.map(({ door }) => door))].toSorted()).toEqual(
      [...Object.keys(OF_THE_CORPUS), ...ELSEWHERE].toSorted(),
    );
  });

  it.each(CORPUS.filter(({ door }) => door in OF_THE_CORPUS))("$door, $lists lists in each other", async (row) => {
    const answers = OF_THE_CORPUS[row.door] as (text: string, row: Row) => unknown;
    const { before, after, lists } = row;
    expect(await answers(`${before}${"[".repeat(lists)}${"]".repeat(lists)}${after}`, row)).toEqual(row.result);
    expect(await answers(`${before}[${after}`, row)).toEqual(row.malformed);
  });
});
